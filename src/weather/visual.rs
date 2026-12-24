// Separate local visual delivery: same validated direct NWS receipt, same gate,
// no sound, networking, website payload, or dependency of the audio worker.
use super::{emergency,timestamp,matching_geocode};
use serde_json::{Value,json};
use std::{collections::{BTreeMap,BTreeSet},fs::{self,OpenOptions},io::{self,Read,Write},os::{fd::AsRawFd,unix::fs::{MetadataExt,OpenOptionsExt,FileTypeExt}},path::{Path,PathBuf},process::{Child,Command,Stdio},sync::mpsc,thread,time::{Duration,Instant}};
type Seen=(i64,u8);
type Row=(String,Vec<String>,u8,Value);
fn hash_file(path:&Path)->io::Result<String>{
 let mut file=fs::File::open(path)?;let mut context=ring::digest::Context::new(&ring::digest::SHA256);
 let mut buf=[0u8;65536];loop{let size=file.read(&mut buf)?;if size==0{break}context.update(&buf[..size]);}
 Ok(context.finish().as_ref().iter().map(|b|format!("{b:02x}")).collect())
}
fn config(base:&Path)->io::Result<PathBuf>{
 let manifest=base.join("visual-enable.json");
 let f=OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(&manifest)?;
 let m=f.metadata()?;if !m.is_file()||m.uid()!=unsafe{libc::geteuid()}||m.nlink()!=1||m.mode()&0o077!=0||m.len()>4096{return Err(io::ErrorKind::InvalidData.into())}
 let v:Value=serde_json::from_reader(f.take(4097))?;
 if v.as_object().is_none_or(|x|x.len()!=5)||v["enabled"]!=true||v["scope"]!="verified-actual-warning-visual-only"{return Err(io::ErrorKind::InvalidData.into())}
 let binary=PathBuf::from(v["binary"].as_str().ok_or(io::ErrorKind::InvalidData)?);
 let m=fs::symlink_metadata(&binary)?;
 if !binary.is_absolute()||!m.is_file()||m.uid()!=unsafe{libc::geteuid()}||m.mode()&0o022!=0||m.mode()&0o100==0||
    binary.canonicalize()?!=binary||v["visual_sha256"].as_str()!=Some(&hash_file(&binary)?)||
    v["source_sha256"].as_str()!=Some(&hash_file(Path::new("/proc/self/exe"))?){return Err(io::ErrorKind::InvalidData.into())}
 Ok(binary)
}
fn display(event:&str)->Option<(&'static str,&'static str)>{
 Some(match event{
 "Tornado Warning"=>("Tornado Warning","Take shelter now in a basement or interior room on the lowest floor, away from windows."),
 "Extreme Wind Warning"=>("Extreme Wind Warning","Shelter now in a sturdy building, away from windows; follow official instructions."),
 "Severe Thunderstorm Warning"=>("Severe Thunderstorm Warning - Destructive","Move to an interior room on the lowest floor, away from windows."),
 "Flash Flood Warning"=>("Flash Flood Warning","Move to higher ground. Never enter floodwater."),
 "Snow Squall Warning"=>("Snow Squall Warning","Avoid travel. If driving, reduce speed and safely leave the roadway when possible."),
 "Dust Storm Warning"=>("Dust Storm Warning","Avoid driving in dust; if caught, pull off the road safely and follow official instructions."),
 "Tsunami Warning"=>("Tsunami Warning","Move to high ground or inland; follow official evacuation orders."),
 "Hurricane Warning"=>("Hurricane Warning","Follow official evacuation orders; otherwise shelter in a sturdy interior room away from windows."),
 "Typhoon Warning"=>("Typhoon Warning","Follow official evacuation orders; otherwise shelter in a sturdy interior room away from windows."),
 "Storm Surge Warning"=>("Storm Surge Warning","Follow evacuation orders and move away from low-lying coastal areas."),
 _=>return None
 })
}
// NWS CAP v1.2 documentation: WEAHandling identifies channel category;
// BLOCKCHANNEL=CMAS excludes WEA. Do not infer cell broadcast from severity.
// Array values are parsed strictly; duplicate case aliases are contradictory.
fn parameter<'a>(p:&'a Value,key:&str)->Result<Option<&'a Vec<Value>>,()>{
 let params=p.get("parameters").and_then(Value::as_object).ok_or(())?;
 let mut matches=params.iter().filter(|(k,_)|k.eq_ignore_ascii_case(key));
 let Some((_,v))=matches.next()else{return Ok(None)};
 if matches.next().is_some(){return Err(())}
 let a=v.as_array().ok_or(())?;
 if a.is_empty()||a.iter().any(|x|x.as_str().is_none_or(|s|s.trim().is_empty())){return Err(())}
 Ok(Some(a))
}
fn exact_parameter(p:&Value,key:&str,want:&str)->bool{
 parameter(p,key).ok().flatten().is_some_and(|a|a.iter().all(|v|v.as_str().is_some_and(|s|s.trim().eq_ignore_ascii_case(want))))
}
fn channels_unblocked(p:&Value)->bool{
 if p.get("parameters").is_none(){return true}
 match parameter(p,"BLOCKCHANNEL"){
  Err(())=>false,
  Ok(Some(a))=>!a.iter().any(|v|v.as_str().is_none_or(|s|{
   let s=s.trim();s.eq_ignore_ascii_case("CMAS")||!["EAS","NWEM","PUBLIC"].iter().any(|x|s.eq_ignore_ascii_case(x))
  })),
  Ok(None)=>true
 }
}
fn impact_allowed(p:&Value)->bool{
 match p["event"].as_str(){
  Some("Snow Squall Warning")=>exact_parameter(p,"snowSquallImpact","SIGNIFICANT"),
  Some("Severe Thunderstorm Warning")=>exact_parameter(p,"thunderstormDamageThreat","DESTRUCTIVE"),
  Some("Flash Flood Warning")=>exact_parameter(p,"flashFloodDamageThreat","CATASTROPHIC")||exact_parameter(p,"flashFloodDamageThreat","CONSIDERABLE"),
  Some(_)=>true,
  None=>false
 }
}
pub(super) fn wea_visual(p:&Value)->bool{
 // NWS identifies WEA-warning types and impact tags. WEAHandling is optional
 // in direct CAP; explicit incompatible, contradictory, or malformed data
 // fail closed. This is local event qualification, not proof of WEA delivery.
 let marker=p.get("parameters").is_none()||parameter(p,"WEAHandling")==Ok(None)||
    exact_parameter(p,"WEAHandling","Imminent Threat");
 marker&&channels_unblocked(p)&&impact_allowed(p)
}
fn rows(doc:&Value,checked:f64)->Vec<Row>{
 emergency::candidates(doc,checked).into_iter().filter_map(|(p,id,refs)|{
  if !wea_visual(p){return None}
  let (title,instruction)=display(p["event"].as_str()?)?;
  let exp=timestamp(p["expires"].as_str()?)?;
  let end=match p.get("ends"){None|Some(Value::Null)=>exp,Some(v)=>exp.min(timestamp(v.as_str()?)?)};
  Some((id,refs,emergency::tier(p),json!({"title":title,"instruction":instruction,"checked_ms":(checked*1000.) as i64,"expires_ms":(end*1000.) as i64})))
 }).collect()
}
// A qualifying current update can extend a visual lease. Explicitly blocked
// or otherwise ineligible updates establish reference identity only; they
// never create or extend a lease.
type Link=(String,String,Vec<String>);
struct Receipt{rows:Vec<Row>,links:Vec<Link>,cancels:Vec<(String,Vec<String>)>}
fn digest_id(s:&str)->String{ring::digest::digest(&ring::digest::SHA256,s.as_bytes()).as_ref().iter().map(|b|format!("{b:02x}")).collect()}
fn snapshot(doc:&Value,checked:f64)->Receipt{
 let links=emergency::candidates(doc,checked).into_iter().filter_map(|(p,id,refs)|{
  let (title,_)=display(p["event"].as_str()?)?;Some((title.into(),id,refs))
 }).collect();
 let cancels=doc["features"].as_array().into_iter().flatten().filter_map(|f|{
  let p=&f["properties"];
  if p["status"]!="Actual"||p["messageType"]!="Cancel"||p["category"]!="Met"||matching_geocode(p)!=Some(true)||
   !p["sender"].as_str().is_some_and(|s|s.ends_with("@noaa.gov"))||timestamp(p["sent"].as_str()?)?>checked{return None}
  let (title,_)=display(p["event"].as_str()?)?;
  let refs=p["references"].as_array()?.iter().filter_map(|r|r["identifier"].as_str()).filter(|s|!s.is_empty()&&s.len()<=512).map(digest_id).collect::<Vec<_>>();
  if refs.is_empty(){return None}Some((title.into(),refs))
 }).collect();
 Receipt{rows:rows(doc,checked),links,cancels}
}
fn shares(ids:&BTreeSet<String>,id:&str,refs:&[String])->bool{ids.contains(id)||refs.iter().any(|r|ids.contains(r))}
struct Active{child:Child,expiry:i64,title:String,ids:BTreeSet<String>}
fn identities(id:&str,refs:&[String])->BTreeSet<String>{std::iter::once(id.to_owned()).chain(refs.iter().cloned()).take(512).collect()}
fn link_ids(ids:&mut BTreeSet<String>,id:&str,refs:&[String]){if ids.len()<512{ids.insert(id.to_owned());}for r in refs{if ids.len()>=512{break}ids.insert(r.clone());}}
fn seen(base:&Path)->io::Result<BTreeMap<String,Seen>>{
 let p=base.join("local-emergency-visual-seen.json");
 let f=match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(&p){Ok(f)=>f,Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(BTreeMap::new()),Err(e)=>return Err(e)};
 let m=f.metadata()?;if !m.is_file()||m.uid()!=unsafe{libc::geteuid()}||m.mode()&0o077!=0||m.nlink()!=1||m.len()>131072{return Err(io::ErrorKind::InvalidData.into())}
 Ok(serde_json::from_reader(f.take(131073))?)
}
fn save(base:&Path,seen:&BTreeMap<String,Seen>)->io::Result<()>{
 let tmp=base.join(format!(".visual-seen-{}.tmp",std::process::id()));
 let mut f=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
 let result=(||{f.write_all(&serde_json::to_vec(seen)?)?;f.sync_all()?;drop(f);fs::rename(&tmp,base.join("local-emergency-visual-seen.json"))})();
 if result.is_err(){let _=fs::remove_file(&tmp);}result
}
fn wayland()->io::Result<(PathBuf,String)>{
 let uid=unsafe{libc::geteuid()};
 let runtime=std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(||PathBuf::from(format!("/run/user/{uid}")));
 let meta=fs::symlink_metadata(&runtime)?;if !meta.is_dir()||meta.uid()!=uid||meta.mode()&0o077!=0{return Err(io::ErrorKind::InvalidData.into())}
 let valid=|name:&str|name.strip_prefix("wayland-").is_some_and(|s|!s.is_empty()&&s.bytes().all(|b|b.is_ascii_digit()))&&fs::symlink_metadata(runtime.join(name)).is_ok_and(|m|m.file_type().is_socket()&&m.uid()==uid);
 if let Ok(name)=std::env::var("WAYLAND_DISPLAY"){if valid(&name){return Ok((runtime,name));}}
 let names=fs::read_dir(&runtime)?.filter_map(Result::ok).filter_map(|e|e.file_name().into_string().ok()).filter(|n|valid(n)).collect::<Vec<_>>();
 if names.len()!=1{return Err(io::ErrorKind::NotConnected.into())}
 Ok((runtime,names.into_iter().next().unwrap()))
}
fn launch(binary:&Path,base:&Path,proof:&Value)->io::Result<Child>{
 let (runtime,display)=wayland()?;
 let mut child=Command::new(binary).arg("--private-source").arg(base).env("QT_QPA_PLATFORM","wayland").env("XDG_RUNTIME_DIR",runtime).env("WAYLAND_DISPLAY",display).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
 let result=(||{
  let mut input=child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
  input.write_all(&serde_json::to_vec(proof)?)?;input.write_all(b"\n")?;drop(input);
  let mut output=child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
  let deadline=Instant::now()+Duration::from_secs(4);let mut buf=Vec::new();let mut part=[0u8;512];
  loop{
   let ms=deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
   if ms<=0{return Err(io::ErrorKind::TimedOut.into())}
   let mut p=libc::pollfd{fd:output.as_raw_fd(),events:libc::POLLIN,revents:0};
   if unsafe{libc::poll(&mut p,1,ms)}<=0{return Err(io::ErrorKind::TimedOut.into())}
   let n=output.read(&mut part)?;if n==0{return Err(io::ErrorKind::BrokenPipe.into())}
   buf.extend_from_slice(&part[..n]);if buf.len()>4096{return Err(io::ErrorKind::InvalidData.into())}
   if String::from_utf8_lossy(&buf).lines().any(|line|line.starts_with("visual_windows_ready ")){return Ok(())}
  }
 })();
 if result.is_err(){let _=child.kill();let _=child.wait();return Err(result.unwrap_err())}
 Ok(child)
}
pub(super) struct Visual(mpsc::SyncSender<(Receipt,f64)>);
impl Visual{
 pub(super) fn new(base:&Path)->Option<Self>{
  let binary=config(base).ok()?;let base=base.to_owned();let (tx,rx)=mpsc::sync_channel::<(Receipt,f64)>(2);
  thread::Builder::new().name("nws-alert-local-visual".into()).spawn(move||{
   let Ok(mut heard)=seen(&base)else{eprintln!("Local emergency visual: private dedup unavailable");return};
   let mut children:BTreeMap<String,Active>=BTreeMap::new();
   eprintln!("Local emergency visual: worker armed");
   while let Ok((receipt,checked))=rx.recv(){
    let now=crate::wall();if !(0.0..60.).contains(&(now-checked)){continue}
    children.retain(|_,a|a.child.try_wait().ok().flatten().is_none());
    // A same-event continuation with no WEA handling only links identity;
    // no new window or revised expiry. No identity => retain bounded expiry.
    for (title,id,refs) in &receipt.links{
     for a in children.values_mut(){if &a.title==title&&shares(&a.ids,id,refs){link_ids(&mut a.ids,id,refs);}}
    }
    // Explicit verified Actual Cancel + same event/ref only, never mere
    // absence or CMAS blocking of a continuation (not retroactive revoke).
    children.retain(|_,a|{
     let cancelled=receipt.cancels.iter().any(|(title,refs)|title==&a.title&&refs.iter().any(|r|a.ids.contains(r)));
     if cancelled{let _=a.child.kill();let _=a.child.wait();false}else{true}
    });
    heard.retain(|_,x|x.0>now as i64);
    for(id,refs,rank,proof)in receipt.rows{
     let now=crate::wall();if !(0.0..60.).contains(&(now-checked))||proof["expires_ms"].as_i64().is_none_or(|e|e<=(now*1000.) as i64){continue}
     let marker=((now as i64)+7*86400,rank);let expiry=proof["expires_ms"].as_i64().unwrap();
     if heard.get(&id).is_some_and(|x|x.1>=rank)||refs.iter().any(|r|heard.get(r).is_some_and(|x|x.1>=rank)){
      // If an undismissed visual window has a verified revised expiry,
      // replace it only after new windows expose successfully. A dismissed
      // warning stays dismissed; ordinary duplicate receipts never respawn.
      let title=proof["title"].as_str().unwrap_or("").to_owned();
      let old=children.iter().find(|(_,a)|a.title==title&&a.expiry!=expiry&&shares(&a.ids,&id,&refs)).map(|(k,_)|k.clone());
      if let Some(old)=old{if config(&base).ok().as_ref()==Some(&binary){if let Ok(child)=launch(&binary,&base,&proof){let mut ids=identities(&id,&refs);if let Some(mut prior)=children.remove(&old){for i in prior.ids{if ids.len()<512{ids.insert(i);}}let _=prior.child.kill();let _=prior.child.wait();}children.insert(id.clone(),Active{child,expiry,title,ids});}}}
      if !heard.contains_key(&id){heard.insert(id,marker);let _=save(&base,&heard);}continue
     }
     if children.len()>=16||config(&base).ok().as_ref()!=Some(&binary){continue}
     match launch(&binary,&base,&proof){
      Ok(child)=>{let title=proof["title"].as_str().unwrap_or("").to_owned();let mut ids=identities(&id,&refs);
       let old=children.iter().find(|(_,a)|a.title==title&&shares(&a.ids,&id,&refs)).map(|(k,_)|k.clone());
       if let Some(old)=old{if let Some(mut prior)=children.remove(&old){for i in prior.ids{if ids.len()<512{ids.insert(i);}}let _=prior.child.kill();let _=prior.child.wait();}}
       children.insert(id.clone(),Active{child,expiry,title,ids});heard.insert(id,marker);let _=save(&base,&heard);eprintln!("Local emergency visual: windows exposed (human visibility unverified)");},
      Err(_)=>eprintln!("Local emergency visual: display delivery failed")
     }
    }
   }
   for(_,mut a)in children{let _=a.child.kill();let _=a.child.wait();}
  }).ok()?;
  Some(Self(tx))
 }
 pub(super) fn accept(&self,doc:&Value,checked:f64){
  // Audio has already enqueued using the same gate; only qualifying, sanitized rows are delivered.
  // Non-WEA continuation/cancellation metadata is hashed identity only, never a warning.
  if self.0.try_send((snapshot(doc,checked),checked)).is_err(){eprintln!("Local emergency visual: queue unavailable")}
 }
}
#[cfg(test)]
mod tests{
 use super::*;
 #[test]fn labels_privacy(){assert_eq!(display("Tornado Warning").unwrap().0,"Tornado Warning");assert!(display("Tornado Watch").is_none());assert!(display("Wind Advisory").is_none());assert_eq!(display("Flash Flood Warning").unwrap().0,"Flash Flood Warning");}
 #[test]fn exact_emergency_gate_and_sanitization(){
  let now=timestamp("2026-12-23T18:50:00Z").unwrap();
  let mut raw=json!({"type":"FeatureCollection","features":[{"type":"Feature","properties":{
   "id":"fixture-private-id","event":"Tornado Warning","severity":"Extreme","urgency":"Immediate","status":"Actual","messageType":"Alert","geocode":{"UGC":["ZZC001"],"SAME":[]},"category":"Met","sender":"w-nws.webmaster@noaa.gov","certainty":"Observed","sent":"2026-12-23T18:49:00Z","effective":"2026-12-23T18:49:00Z","expires":"2026-12-23T19:00:00Z","ends":null,"references":[],"description":"fixture private location","parameters":{"WEAHandling":["Imminent Threat"],"BLOCKCHANNEL":["EAS","NWEM"]}}}]});
  let v=rows(&raw,now);assert_eq!(v.len(),1);assert_eq!(v.len(),emergency::candidates(&raw,now).len());
  let proof=&v[0].3;assert_eq!(proof.as_object().unwrap().len(),4);assert!(!proof.to_string().contains("fixture"));assert!(!proof.to_string().contains("geocode"));
  for e in ["Tornado Watch","Wind Advisory","Flood Warning","Severe Thunderstorm Warning","Flash Flood Warning"]{
   raw["features"][0]["properties"]["event"]=json!(e);
   assert!(rows(&raw,now).is_empty());assert!(emergency::candidates(&raw,now).is_empty());
  }
  raw["features"][0]["properties"]["parameters"]=json!({"WEAHandling":["Imminent Threat"],"flashFloodDamageThreat":["CONSIDERABLE"]});assert_eq!(rows(&raw,now).len(),1);
  raw["features"][0]["properties"]["parameters"]=json!({"WEAHandling":["Imminent Threat"],"flashFloodDamageThreat":["CATASTROPHIC"]});assert_eq!(rows(&raw,now).len(),1);
  raw["features"][0]["properties"]["event"]=json!("Severe Thunderstorm Warning");
  raw["features"][0]["properties"]["parameters"]=json!({"WEAHandling":["Imminent Threat"],"thunderstormDamageThreat":["DESTRUCTIVE"]});assert_eq!(rows(&raw,now).len(),1);
  raw["features"][0]["properties"]["urgency"]=json!("Expected");assert!(rows(&raw,now).is_empty());
  raw["features"][0]["properties"]["urgency"]=json!("Immediate");raw["features"][0]["properties"]["status"]=json!("Test");assert!(rows(&raw,now).is_empty());
 }
 #[test]fn official_wea_routing_and_impact(){
  let now=timestamp("2026-12-23T18:50:00Z").unwrap();
  let mut raw=json!({"type":"FeatureCollection","features":[{"type":"Feature","properties":{
    "id":"fixture","event":"Tornado Warning","severity":"Extreme","urgency":"Immediate","status":"Actual","messageType":"Alert",
    "geocode":{"UGC":["ZZC001"],"SAME":[]},"category":"Met","sender":"w-nws.webmaster@noaa.gov","certainty":"Observed",
    "sent":"2026-12-23T18:49:00Z","effective":"2026-12-23T18:49:00Z","expires":"2026-12-23T19:00:00Z","ends":null,"references":[],
    "parameters":{"WEAHandling":["Imminent Threat"],"BLOCKCHANNEL":["EAS","NWEM"]}}}]});
  let positive=json!({"WEAHandling":["Imminent Threat"],"BLOCKCHANNEL":["EAS","NWEM"]});
  assert_eq!(rows(&raw,now).len(),1);
  for params in [
    json!({}),json!({"CMAMtext":["fixture"]}),json!({"WEAHandling":"Imminent Threat"}),
    json!({"WEAHandling":["Imminent Threat","Public Safety"]}),json!({"WEAHandling":["Public Safety"]}),
    json!({"WEAHandling":["Imminent Threat"],"BLOCKCHANNEL":["CMAS","EAS"]}),
    json!({"WEAHandling":["Imminent Threat"],"BLOCKCHANNEL":["cmas"]}),
    json!({"WEAHandling":["Imminent Threat"],"BLOCKCHANNEL":"CMAS"}),
    json!({"WEAHandling":["Imminent Threat"],"BLOCKCHANNEL":["UNKNOWN"]}),
    json!({"WEAHandling":["Imminent Threat"],"weahandling":["Public Safety"]})]{
   raw["features"][0]["properties"]["parameters"]=params;
   let p=&raw["features"][0]["properties"];let allowed=parameter(p,"WEAHandling")==Ok(None);assert_eq!(wea_visual(p),allowed);assert_eq!(rows(&raw,now).len(),usize::from(allowed));assert_eq!(emergency::candidates(&raw,now).len(),1);
  }
  raw["features"][0]["properties"]["event"]=json!("Snow Squall Warning");
  raw["features"][0]["properties"]["parameters"]=positive.clone();assert!(rows(&raw,now).is_empty());assert_eq!(emergency::candidates(&raw,now).len(),1);
  raw["features"][0]["properties"]["parameters"]["snowSquallImpact"]=json!(["GENERAL"]);assert!(rows(&raw,now).is_empty());
  raw["features"][0]["properties"]["parameters"]["snowSquallImpact"]=json!(["SIGNIFICANT","GENERAL"]);assert!(rows(&raw,now).is_empty());
  raw["features"][0]["properties"]["parameters"]["snowSquallImpact"]=json!("SIGNIFICANT");assert!(rows(&raw,now).is_empty());
  raw["features"][0]["properties"]["parameters"]["snowSquallImpact"]=json!(["SIGNIFICANT"]);assert_eq!(rows(&raw,now).len(),1);
  raw["features"][0]["properties"]["parameters"]["BLOCKCHANNEL"]=json!(["CMAS"]);assert!(rows(&raw,now).is_empty());
  raw["features"][0]["properties"]["event"]=json!("Severe Thunderstorm Warning");raw["features"][0]["properties"]["parameters"]=positive.clone();assert!(rows(&raw,now).is_empty());
  raw["features"][0]["properties"]["parameters"]["thunderstormDamageThreat"]=json!(["DESTRUCTIVE","CONSIDERABLE"]);assert!(rows(&raw,now).is_empty());assert_eq!(emergency::candidates(&raw,now).len(),1);
  raw["features"][0]["properties"]["parameters"]["thunderstormDamageThreat"]=json!(["DESTRUCTIVE"]);assert_eq!(rows(&raw,now).len(),1);
  raw["features"][0]["properties"]["event"]=json!("Flash Flood Warning");raw["features"][0]["properties"]["parameters"]=positive;
  raw["features"][0]["properties"]["parameters"]["flashFloodDamageThreat"]=json!(["CONSIDERABLE"]);assert_eq!(rows(&raw,now).len(),1);assert_eq!(emergency::candidates(&raw,now).len(),1);
  raw["features"][0]["properties"]["parameters"]["flashFloodDamageThreat"]=json!(["CATASTROPHIC","CONSIDERABLE"]);assert!(rows(&raw,now).is_empty());
  raw["features"][0]["properties"]["parameters"]["flashFloodDamageThreat"]=json!(["CATASTROPHIC"]);assert_eq!(rows(&raw,now).len(),1);
 }
 #[test]fn continuation_never_extends_and_explicit_cancel_links(){
  let now=timestamp("2026-12-23T18:50:00Z").unwrap();
  let mut raw=json!({"type":"FeatureCollection","features":[{"type":"Feature","properties":{
    "id":"proof-original","event":"Tornado Warning","severity":"Extreme","urgency":"Immediate","status":"Actual","messageType":"Alert",
    "geocode":{"UGC":["ZZC001"],"SAME":[]},"category":"Met","sender":"w-nws.webmaster@noaa.gov","certainty":"Observed",
    "sent":"2026-12-23T18:49:00Z","effective":"2026-12-23T18:49:00Z","expires":"2026-12-23T19:00:00Z","ends":null,"references":[],
    "parameters":{"WEAHandling":["Imminent Threat"]}}}]});
  let r=snapshot(&raw,now);assert_eq!(r.rows.len(),1);
  let(id,refs,_,proof)=&r.rows[0];let expiry=proof["expires_ms"].as_i64().unwrap();let mut ids=identities(id,refs);
  let p=&mut raw["features"][0]["properties"];p["id"]=json!("continuation");p["messageType"]=json!("Update");p["references"]=json!([{"identifier":"proof-original"}]);p["expires"]=json!("2026-12-23T20:00:00Z");p["parameters"]=json!({"BLOCKCHANNEL":["CMAS"]});
  let r=snapshot(&raw,now);assert!(r.rows.is_empty());assert!(r.cancels.is_empty());assert_eq!(r.links.len(),1);
  let(title,id,refs)=&r.links[0];assert_eq!(title,"Tornado Warning");assert!(shares(&ids,id,refs));link_ids(&mut ids,id,refs);assert!(ids.contains(&digest_id("continuation")));
  assert_eq!(expiry,(timestamp("2026-12-23T19:00:00Z").unwrap()*1000.) as i64);
  let p=&mut raw["features"][0]["properties"];p["id"]=json!("cancel");p["messageType"]=json!("Cancel");p["references"]=json!([{"identifier":"continuation"}]);
  let r=snapshot(&raw,now);assert!(r.rows.is_empty());assert_eq!(r.cancels.len(),1);assert_eq!(r.cancels[0].0,"Tornado Warning");assert!(r.cancels[0].1.iter().any(|r|ids.contains(r)));
  raw["features"][0]["properties"]["status"]=json!("Test");assert!(snapshot(&raw,now).cancels.is_empty());
 }
 #[test]fn missing_config_is_disabled(){assert!(config(Path::new("/nonexistent/nws-alert-visual-fixture")).is_err());}
}
