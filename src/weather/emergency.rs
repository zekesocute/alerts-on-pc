// Private native-only alarm. The caller is the direct HTTPS NWS fetch; never
// consume a website snapshot, fixture endpoint, cached sample, or request input.
use super::{alerts,matching_geocode,timestamp,exclusive};
use serde_json::Value;
use std::{collections::BTreeMap,fs::{self,OpenOptions},io::{self,Write,Read},os::unix::fs::{OpenOptionsExt,MetadataExt},path::{Path,PathBuf},process::{Child,Command,Stdio},time::{Duration,Instant}};
fn hash(s:&str)->String {ring::digest::digest(&ring::digest::SHA256,s.as_bytes()).as_ref().iter().map(|b|format!("{b:02x}")).collect()}
fn tagged(p:&Value,k:&str,allowed:&[&str])->bool {
 p["parameters"][k].as_array().is_some_and(|a|a.iter().any(|x|x.as_str().is_some_and(|v|allowed.iter().any(|t|v.eq_ignore_ascii_case(t)))))
}
fn eligible(p:&Value,now:f64)->bool {
 if p["status"]!="Actual"||!matches!(p["messageType"].as_str(),Some("Alert"|"Update"))||
    matching_geocode(p)!=Some(true)||p["category"]!="Met"||
    !p["sender"].as_str().is_some_and(|s|s.ends_with("@noaa.gov"))||
    !matches!(p["severity"].as_str(),Some("Extreme"|"Severe"))||
    p["urgency"]!="Immediate"||!matches!(p["certainty"].as_str(),Some("Observed"|"Likely")) {return false}
 let Some(sent)=p["sent"].as_str().and_then(timestamp)else{return false};
 let Some(effective)=p["effective"].as_str().and_then(timestamp)else{return false};
 let Some(exp)=p["expires"].as_str().and_then(timestamp)else{return false};
 let end=match p.get("ends"){None|Some(Value::Null)=>exp,Some(v)=>match v.as_str().and_then(timestamp){Some(x)=>exp.min(x),None=>return false}};
 if sent>now||effective>now||end<=now||sent>end{return false}
 // NWS WEA categories and their impact-based thresholds, restricted further
 // to actual immediate severe/extreme threats, never watches or advisories.
 match p["event"].as_str(){
  Some("Tornado Warning"|"Extreme Wind Warning"|"Snow Squall Warning"|"Dust Storm Warning"|"Tsunami Warning"|"Hurricane Warning"|"Typhoon Warning"|"Storm Surge Warning")=>true,
  // Life-threatening flash flood warnings include considerable and catastrophic impact tags.
  Some("Flash Flood Warning")=>tagged(p,"flashFloodDamageThreat",&["CONSIDERABLE","CATASTROPHIC"]),
  Some("Severe Thunderstorm Warning")=>tagged(p,"thunderstormDamageThreat",&["DESTRUCTIVE"]),
  _=>false
 }
}
pub(super) fn tier(p:&Value)->u8{
 if tagged(p,"tornadoDamageThreat",&["CATASTROPHIC"])||tagged(p,"flashFloodDamageThreat",&["CATASTROPHIC"]){3}
 else if tagged(p,"tornadoDamageThreat",&["CONSIDERABLE"])||tagged(p,"flashFloodDamageThreat",&["CONSIDERABLE"]){2}else{1}
}
pub(super) fn candidates(doc:&Value,now:f64)->Vec<(&Value,String,Vec<String>)>{
 if alerts(doc,now).is_none(){return vec![]}
 doc["features"].as_array().into_iter().flatten().filter_map(|f|{
  let p=&f["properties"];if !eligible(p,now){return None}
  let id=hash(p["id"].as_str()?);
  let refs=p["references"].as_array().into_iter().flatten()
    .filter_map(|r|r["identifier"].as_str()).filter(|s|s.len()<=512).map(hash).collect();
  Some((p,id,refs))
 }).collect()
}
pub(super) struct Alarm(std::sync::mpsc::SyncSender<(Value,f64)>,std::thread::JoinHandle<()>);
impl Alarm{
 pub(super) fn new(base:&Path)->io::Result<Self> {
  let (tx,rx)=std::sync::mpsc::sync_channel::<(Value,f64)>(2);
  let base=base.to_owned();
  let worker=std::thread::Builder::new().name("nws-alert-local".into()).spawn(move||{
   let mut state=State{base,heard:BTreeMap::new(),loaded:false};
   loop{
    let item=if exclusive::pending(&state.base){
     if !exclusive::recover(&state.base){eprintln!("Local emergency warning: pending audio restoration will retry");}
     if exclusive::pending(&state.base){match rx.recv_timeout(Duration::from_secs(2)){Ok(x)=>Some(x),Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>continue,Err(_)=>None}}
     else{rx.recv().ok()}
    }else{rx.recv().ok()};
    let Some((doc,checked))=item else{break};
    let now=crate::wall();
    if (0.0..60.0).contains(&(now-checked)){state.accept(&doc,now,checked);}
   }
  })?;
  Ok(Self(tx,worker))
 }
 pub(super) fn check(&self)->io::Result<()>{if self.1.is_finished(){Err(io::ErrorKind::BrokenPipe.into())}else{Ok(())}}
 pub(super) fn accept(&mut self,doc:&Value,now:f64)->io::Result<()>{
  self.check()?;
  if !candidates(doc,now).is_empty(){match self.0.try_send((doc.clone(),now)){Ok(())=>{},Err(std::sync::mpsc::TrySendError::Full(_))=>eprintln!("Local emergency warning: alarm queue unavailable"),Err(std::sync::mpsc::TrySendError::Disconnected(_))=>return Err(io::ErrorKind::BrokenPipe.into())}}
  Ok(())
 }
}
type Seen=(i64,u8);
struct State{base:PathBuf,heard:BTreeMap<String,Seen>,loaded:bool}
fn already_heard(heard:&BTreeMap<String,Seen>,id:&str,refs:&[String],rank:u8)->bool{
 heard.get(id).is_some_and(|x|x.1>=rank)||refs.iter().any(|r|heard.get(r).is_some_and(|x|x.1>=rank))
}
impl State{
 fn state_path(&self)->PathBuf{self.base.join("local-emergency-alert-seen.json")}
 fn read_state(&mut self)->io::Result<()>{
  let p=self.state_path();
  match fs::symlink_metadata(&p){
   Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
   Err(e)=>return Err(e),
   Ok(m)=>{
    if !m.is_file()||m.uid()!=unsafe{libc::getuid()}||m.mode()&0o077!=0||m.len()>131072{return Err(io::ErrorKind::InvalidData.into())}
    self.heard=serde_json::from_slice(&fs::read(&p)?)?;
   }
  }
  self.loaded=true;Ok(())
 }
 fn save_state(&self)->io::Result<()> {
  let p=self.state_path();let tmp=self.base.join(format!(".emergency-seen-{}.tmp",std::process::id()));
  let mut f=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
  let result=(||{f.write_all(&serde_json::to_vec(&self.heard)?)?;f.sync_all()?;drop(f);fs::rename(&tmp,&p)})();
  if result.is_err(){let _=fs::remove_file(&tmp);}result
 }
 pub(super) fn accept(&mut self,doc:&Value,now:f64,checked:f64) {
  if !self.loaded&&self.read_state().is_err(){eprintln!("Local emergency warning: unable to load deduplication state");return}
  self.heard.retain(|_,seen|seen.0>now as i64);
  for (p,id,refs) in candidates(doc,now){
   let rank=tier(p);let seen=((now as i64)+7*86400,rank);
   if already_heard(&self.heard,&id,&refs,rank){
    if !self.heard.contains_key(&id){self.heard.insert(id,seen);let _=self.save_state();}
    continue
   }
   let wall=crate::wall();
   if !official_signal_allowed(p,checked,wall){continue}
   // Only the fixed, hash-verified AOSP recording is eligible for actual warnings.
   if play(&self.base,Playback::Warning{p,checked}).is_ok(){
    self.heard.insert(id,seen);
    if self.save_state().is_err(){eprintln!("Local emergency warning: deduplication persistence failed")}
    eprintln!("Local emergency warning: emergency audio playback completed");
   }else{eprintln!("Local emergency warning: audio delivery failed; will retry on a fresh qualifying response")}
  }
 }
}
// Exact AOSP recording and separate licensed ordinary diagnostic. There is
// no user-controlled diagnostic audio path; cross-substitution fails closed.
const OFFICIAL_HASH:&str="2418cf51fcab4b4cb1d1171f9fad9ee65f26a9866840324c22685acaf41761b7";
const DIAGNOSTIC_HASH:&str="864b0fe1e6141f6c2a0929b27b4544021b599704818eb7e7a8728a8b4af669c4";
const OFFICIAL_BYTES:usize=22720;
const DIAGNOSTIC_BYTES:usize=1536044;
fn exact_hash(data:&[u8],size:usize,expected:&str)->bool {
 data.len()==size&&ring::digest::digest(&ring::digest::SHA256,data).as_ref().iter().map(|b|format!("{b:02x}")).collect::<String>()==expected
}
fn sound(base:&Path,is_test:bool)->io::Result<Vec<u8>> {
 let (filename,size,expected)=if is_test{("diagnostic.wav",DIAGNOSTIC_BYTES,DIAGNOSTIC_HASH)}else{("alarm.ogg",OFFICIAL_BYTES,OFFICIAL_HASH)};
 let f=OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(base.join(filename))?;
 let m=f.metadata()?;
 if !m.is_file()||m.uid()!=unsafe{libc::geteuid()}||m.nlink()!=1||m.mode()&0o777!=0o600||m.len()!=size as u64{return Err(io::ErrorKind::InvalidData.into())}
 let mut bytes=Vec::new();f.take((size+1) as u64).read_to_end(&mut bytes)?;
 if !exact_hash(&bytes,size,expected){return Err(io::ErrorKind::InvalidData.into())}
 if is_test {validate_wav(&bytes)?;}
 Ok(bytes)
}
fn official_signal_allowed(p:&Value,checked:f64,now:f64)->bool{
 (0.0..60.0).contains(&(now-checked))&&eligible(p,now)&&super::visual::wea_visual(p)
}
#[derive(Clone,Copy)]
enum Playback<'a>{Diagnostic,Warning{p:&'a Value,checked:f64}}
impl Playback<'_>{
 fn is_test(self)->bool{matches!(self,Self::Diagnostic)}
 fn allowed(self)->bool{match self{Self::Diagnostic=>true,Self::Warning{p,checked}=>official_signal_allowed(p,checked,crate::wall())}}
 fn event(self)->&'static str{if self.is_test(){"SETUP TEST — no emergency"}else{"Emergency weather warning"}}
}
fn validate_wav(b:&[u8])->io::Result<()> {
 let bad=||io::Error::from(io::ErrorKind::InvalidData);
 if b.len()<44{return Err(bad())}
 let u16at=|i|u16::from_le_bytes(b[i..i+2].try_into().unwrap());
 let u32at=|i|u32::from_le_bytes(b[i..i+4].try_into().unwrap());
 if &b[0..4]!=b"RIFF"||&b[8..16]!=b"WAVEfmt "||u32at(4) as usize!=b.len()-8||u32at(16)!=16||u16at(20)!=1||u16at(22)!=1||u32at(24)!=48000||u32at(28)!=96000||u16at(32)!=2||u16at(34)!=16||&b[36..40]!=b"data"||u32at(40) as usize!=b.len()-44||b.len()%2!=0||!(15*96000..=18*96000).contains(&(b.len()-44)){return Err(bad())}
 if !b[44..].chunks_exact(2).any(|x|i16::from_le_bytes([x[0],x[1]]).unsigned_abs()>256){return Err(bad())}
 Ok(())
}
pub(super) fn validate_sound(base:&Path)->io::Result<()>{sound(base,false).map(|_|())}
pub(super) fn test_audio(base:&Path)->io::Result<()>{play(base,Playback::Diagnostic)}
fn route_ready(mute:&[u8],volume:&[u8])->bool {
 String::from_utf8_lossy(mute).contains("Mute: no")&&String::from_utf8_lossy(volume).split_whitespace().filter_map(|v|v.strip_suffix('%')).filter_map(|n|n.parse::<u32>().ok()).any(|n|n>0)
}
// The alert is its own Alarm role. The Notification role was independently
// muted by the desktop despite an unmuted sink and successful player exit.
fn alarm_props_for(name:&str,app_id:&str)->String{
 format!(r#"{{ application.name = "Local Weather Alert" application.id = "{}" node.name = "{}" node.dont-reconnect = true }}"#,app_id,name)
}
pub(super) fn valid_sink_name(s:&str)->bool{!s.is_empty()&&s.len()<=256&&s.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'|b'.'|b':'))}
fn volume_positive(sink:&Value)->bool{
 sink["volume"].as_object().is_some_and(|a|a.values().any(|v|v["value"].as_u64().is_some_and(|v|v>0)))
}
// ALSA's ELD filenames enumerate pins/devices, not the stable PCM
// numbers exposed by PipeWire. Read the exact ALSA per-PCM controls instead.
fn numeric(v:&Value)->Option<u32>{
 let n=v.as_u64().or_else(||v.as_str().and_then(|s|if !s.is_empty()&&s.bytes().all(|b|b.is_ascii_digit()){s.parse().ok()}else{None}))?;
 u32::try_from(n).ok().filter(|n|*n<=255)
}
fn consistent(p:&Value,keys:&[&str])->Option<u32>{
 let mut result=None;
 for key in keys{
  if let Some(v)=p.get(*key){let n=numeric(v)?;if result.is_some_and(|old|old!=n){return None}result=Some(n);}
 }
 result
}
fn pcm_address(p:&Value)->Option<(u32,u32)>{
 let card=consistent(p,&["alsa.card","api.alsa.card","api.alsa.pcm.card"])?;
 let device=consistent(p,&["alsa.device","api.alsa.pcm.device"])?;
 // hw:C,D addresses are exact. hdmi:C,INDEX is a plugin profile index,
 // not a PCM number, so do not misinterpret it.
 if let Some(path)=p["api.alsa.path"].as_str().and_then(|v|v.strip_prefix("hw:")){
  let (c,d)=path.split_once(',')?;
  if c.parse::<u32>().ok()!=Some(card)||d.parse::<u32>().ok()!=Some(device){return None}
 }
 Some((card,device))
}
fn hdmi_word(s:&str)->bool{
 let s=s.to_ascii_lowercase();s.contains("hdmi")||s.contains("displayport")||s.contains("display port")
}
fn display_sink(s:&Value)->bool{
 let p=&s["properties"];
 for v in [&s["name"],&s["active_port"],&p["alsa.name"],&p["device.profile.name"],&p["api.alsa.path"]]{
  if v.as_str().is_some_and(hdmi_word){return true}
 }
 // Pro-audio sinks use generic node names. The kernel PCM info independently
 // identifies an HDMI/DP playback device even when node labels omit HDMI.
 pcm_address(p).is_some_and(|(c,d)|fs::read_to_string(format!("/proc/asound/card{c}/pcm{d}p/info")).ok()
  .is_some_and(|v|v.lines().filter_map(|l|l.strip_prefix("name:").or_else(||l.strip_prefix("id:"))).any(hdmi_word)))
}
#[derive(Default,Clone,Copy)]
struct DisplayPcm{jack:Option<bool>,eld:Option<bool>}
fn display_controls(text:&str)->BTreeMap<u32,DisplayPcm>{
 let mut out=BTreeMap::<u32,DisplayPcm>::new();
 let mut field=None;
 for line in text.lines(){
  let l=line.trim();
  if l.starts_with("numid="){
   field=None;
   if let Some(rest)=l.split_once(",iface=CARD,name='HDMI/DP,pcm=").map(|(_,r)|r){
    if let Some(d)=rest.strip_suffix(" Jack'").and_then(|v|v.parse::<u32>().ok()).filter(|v|*v<=255){field=Some((d,false));}
   }else if let Some(rest)=l.split_once(",iface=PCM,name='ELD',device=").map(|(_,r)|r){
    if let Ok(d)=rest.parse::<u32>(){if d<=255{field=Some((d,true));}}
   }
  }
  if let Some((d,eld))=field{
   if let Some(values)=l.strip_prefix(": values="){
    let slot=out.entry(d).or_default();
    if eld{
     // An unplugged output advertises zero bytes. A valid ELD starts with
     // a nonzero ELD version and includes the 20-byte fixed ELD header.
     let bytes=values.split(',').map(|s|s.strip_prefix("0x").and_then(|v|u8::from_str_radix(v,16).ok())).collect::<Option<Vec<_>>>();
     let present=bytes.is_some_and(|b|b.len()>=20&&b.len()<=256&&b[0]>>3!=0);
     slot.eld=Some(slot.eld.unwrap_or(true)&&present);
    }else{
     let present=values=="on";slot.jack=Some(slot.jack.unwrap_or(true)&&present);
    }
    field=None;
   }
  }
 }
 out
}
fn display_pcm_ready(controls:&BTreeMap<u32,DisplayPcm>,device:u32)->bool{
 controls.get(&device).is_some_and(|v|v.jack==Some(true)&&v.eld==Some(true))
}
// A card-wide explicit disconnected ELD census can reject a phantom card,
// but only per-PCM controls prove an individual display target is connected.
fn card_eld_disconnected(root:&Path,card:u32)->bool{
 let Ok(files)=fs::read_dir(root.join(format!("card{card}")))else{return false};
 let mut found=false;
 for entry in files{
  let Ok(entry)=entry else{return false};
  if !entry.file_name().to_str().is_some_and(|n|n.starts_with("eld#")){continue}
  let Ok(data)=fs::read_to_string(entry.path())else{return false};
  let mut present=data.lines().filter_map(|l|l.strip_prefix("monitor_present").map(str::trim));
  if present.next()!=Some("0")||present.next().is_some(){return false}
  found=true;
 }
 found
}
fn available_sinks(doc:&Value,mut display_ready:impl FnMut(u32,u32)->bool)->Option<Vec<String>>{
 let rows=doc.as_array()?;let mut result=Vec::new();
 for s in rows{
  let Some(name)=s["name"].as_str().filter(|v|valid_sink_name(v))else{continue};
  let p=&s["properties"];
  // Physical local audio hardware only. No network/virtual destinations;
  // a jack with unknown availability is still attempted (many wired jacks
  // cannot report insertion), while an explicitly unavailable port is not.
  let alsa=name.starts_with("alsa_output.")&&p["device.api"]=="alsa";
  let local=alsa||(name.starts_with("bluez_output.")&&p["device.api"]=="bluez5"&&p["device.bus"]=="bluetooth");
  if !local||s["mute"]!=false||!volume_positive(s){continue}
  let unavailable=s["active_port"].as_str().is_some_and(|port|s["ports"].as_array().is_some_and(|a|a.iter().any(|p|p["name"]==port&&matches!(p["availability"].as_str(),Some("not available"|"unavailable"|"no")))));
  if unavailable{continue}
  if alsa{
   // A generic pro-output without any trustworthy PCM identity cannot be
   // classified as analog; don't treat an ambiguous display as physical.
   if name.contains(".pro-output-")&&p["alsa.name"].as_str().is_none()&&pcm_address(p).is_none(){continue}
   if display_sink(s)&&!pcm_address(p).is_some_and(|(card,device)|display_ready(card,device)){continue}
  }
  if !result.iter().any(|v|v==name)&&result.len()<32{result.push(name.to_owned());}
 }
 Some(result)
}
fn output_targets()->io::Result<Vec<String>>{
 let all=Command::new("/usr/bin/timeout").env("LC_ALL","C").args(["2s","/usr/bin/pactl","-f","json","list","sinks"]).output();
 let mut cards=BTreeMap::<u32,BTreeMap<u32,DisplayPcm>>::new();
 let mut targets=all.ok().filter(|v|v.status.success()).and_then(|v|serde_json::from_slice(&v.stdout).ok()).and_then(|v|available_sinks(&v,|card,device|{
  if !cards.contains_key(&card){
   if cards.len()>=8{return false}
   let controls=if card_eld_disconnected(Path::new("/proc/asound"),card){None}else{
    Command::new("/usr/bin/timeout").env("LC_ALL","C").args(["2s","/usr/bin/amixer","-c",&card.to_string(),"contents"]).output().ok()
      .filter(|o|o.status.success()&&o.stdout.len()<=262144).and_then(|o|String::from_utf8(o.stdout).ok())
   };
   cards.insert(card,controls.as_deref().map(display_controls).unwrap_or_default());
  }
  cards.get(&card).is_some_and(|map|display_pcm_ready(map,device))
 })).unwrap_or_default();
 // Never fall back to a route rejected by physical detection. Respect the
 // user's explicit allowlist even if no selected outputs remain.
 let area=super::AREA.get().ok_or(io::ErrorKind::InvalidData)?;
 if !area.outputs.is_empty(){targets.retain(|s|area.outputs.contains(s));}
 if targets.is_empty(){return Err(io::ErrorKind::NotConnected.into())}
 Ok(targets)
}
fn graph_ready_for_app(doc:&Value,target:&str,stream:&str,app_id:&str)->bool{
 let Some(rows)=doc.as_array()else{return false};
 let mut sink=None;let mut alarm=None;
 for row in rows{
  if row["type"]!="PipeWire:Interface:Node"{continue}
  let n=&row["info"];let props=&n["props"];
  if props["node.name"]==target&&props["media.class"]=="Audio/Sink"{
   if !n["params"]["Props"].as_array().is_some_and(|a|a.iter().any(|x|x["mute"]==false&&x["softMute"]!=true&&x["volume"].as_f64().is_some_and(|v|v>0.)&&x["channelVolumes"].as_array().is_some_and(|a|a.iter().any(|v|v.as_f64().is_some_and(|v|v>0.))))){return false}
   sink=row["id"].as_u64();
  }
  if props["node.name"]==stream&&props["application.id"]==app_id&&props["media.role"]=="Alarm"{
   if alarm.is_some()||n["state"]!="running"{return false}
   let good=n["params"]["Props"].as_array().is_some_and(|a|a.iter().any(|x|x["mute"]==false&&x["softMute"]!=true&&x["volume"].as_f64().is_some_and(|v|v>=0.99)&&x["channelVolumes"].as_array().is_some_and(|a|a.iter().any(|y|y.as_f64().is_some_and(|v|v>0.)))));
   if !good{return false}
   alarm=row["id"].as_u64();
  }
 }
 let (Some(sink),Some(alarm))=(sink,alarm)else{return false};
 let links=rows.iter().filter(|x|x["type"]=="PipeWire:Interface:Link"&&x["info"]["output-node-id"].as_u64()==Some(alarm)).collect::<Vec<_>>();
 !links.is_empty()&&links.iter().all(|l|l["info"]["input-node-id"].as_u64()==Some(sink)&&l["info"]["state"]=="active")
}
#[cfg(test)]fn alarm_props(name:&str)->String{alarm_props_for(name,"org.nwsalert.local")}
#[cfg(test)]fn graph_ready_for(doc:&Value,target:&str,stream:&str)->bool{graph_ready_for_app(doc,target,stream,"org.nwsalert.local")}
#[cfg(test)]fn graph_ready(doc:&Value,target:&str)->bool{graph_ready_for(doc,target,"nws-alert-local")}
struct ActiveOutput{child:Child,target:String,stream:String,start:Instant,verified:bool}
impl Drop for ActiveOutput{fn drop(&mut self){if self.child.try_wait().ok().flatten().is_none(){let _=self.child.kill();let _=self.child.wait();}}}
// A setup diagnostic never issues any soft-mute or restoration operations.
// It yields to every other Alarm-role stream, including a genuine warning
// from a differently installed application or private instance.
const REAL_APP:&str="org.nwsalert.local";
const TEST_APP:&str="org.nwsalert.local.diagnostic";
fn diagnostic_clear(doc:&Value,own:&[String])->bool {
 let Some(rows)=doc.as_array()else{return false};
 !rows.iter().any(|n|{
  let p=&n["info"]["props"];
  n["type"]=="PipeWire:Interface:Node"&&p["media.class"]=="Stream/Output/Audio"&&
    p["media.role"].as_str().is_some_and(|s|s.eq_ignore_ascii_case("Alarm"))&&
    !(p["application.id"]==TEST_APP&&p["node.name"].as_str().is_some_and(|s|own.iter().any(|x|x==s)))
 })
}
fn checked_play(path:&Path,targets:&[String],base:&Path,duration:Duration,playback:Playback)->io::Result<()>{
 if !playback.allowed(){return Err(io::ErrorKind::PermissionDenied.into())}
 let is_test=playback.is_test();
 let app=if is_test{TEST_APP}else{REAL_APP};
 let streams:Vec<_>=targets.iter().enumerate().map(|(i,_)|if is_test{format!("nws-alert-diagnostic-{}-{i}",std::process::id())}else{format!("nws-alert-local-{i}")}).collect();
 // No Exclusive object is constructed in diagnostic mode: no mute ledger,
 // recover, ensure, finish, or Drop method can modify competing audio.
 let mut exclusive=if is_test{None}else{Some(exclusive::Exclusive::new(base))};
 let mut isolated=exclusive.as_mut().is_none_or(|e|exclusive::graph().is_some_and(|v|e.ensure(&v)));
 if is_test&&!exclusive::graph().is_some_and(|v|diagnostic_clear(&v,&streams)){
  return Err(io::Error::new(io::ErrorKind::Interrupted,"Another alarm is present or audio graph is unavailable; diagnostic not started"))
 }
 let mut children=Vec::new();
 for (i,target) in targets.iter().enumerate(){
  if !playback.allowed(){drop(children);return Err(io::ErrorKind::PermissionDenied.into())}
  if is_test&&!exclusive::graph().is_some_and(|v|diagnostic_clear(&v,&streams)){
   drop(children);return Err(io::Error::new(io::ErrorKind::Interrupted,"Diagnostic yielded to another alarm or unavailable audio graph"))
  }
  let stream=streams[i].clone();let props=alarm_props_for(&stream,app);
  match Command::new("/usr/bin/pw-play").args(["--media-role=Alarm","--volume=1.0","--target",target,"--properties",&props]).arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn(){
   Ok(child)=>children.push(ActiveOutput{child,target:target.clone(),stream,start:Instant::now(),verified:false}),
   Err(_)=>eprintln!("Local emergency warning: one output could not start"),
  }
 }
 let mut complete=0usize;
 while !children.is_empty(){
  let graph=exclusive::graph();
  if is_test&&!graph.as_ref().is_some_and(|v|diagnostic_clear(v,&streams)){
   drop(children);return Err(io::Error::new(io::ErrorKind::Interrupted,"Diagnostic yielded to another alarm or unavailable audio graph"))
  }
  if let Some(e)=exclusive.as_mut(){
   if let Some(v)=graph.as_ref(){if !e.ensure(v){isolated=false;}}else{isolated=false;}
  }
  children.retain_mut(|r|{
   let elapsed=r.start.elapsed();
   match r.child.try_wait(){
    Ok(Some(status))=>{if status.success()&&r.verified&&elapsed>=duration.saturating_sub(Duration::from_secs(1)){complete+=1;}return false},
    Err(_)=>return false,Ok(None)=>{}
   }
   if elapsed>duration+Duration::from_secs(5){return false}
   if let Some(doc)=graph.as_ref(){
    if graph_ready_for_app(doc,&r.target,&r.stream,app){r.verified=true}
    else if elapsed>Duration::from_secs(2)&&elapsed<duration.saturating_sub(Duration::from_secs(1)){return false}
   }
   true
  });
  if !children.is_empty(){std::thread::sleep(Duration::from_millis(150));}
 }
 if let Some(e)=exclusive.as_mut(){if !e.finish(){eprintln!("Local emergency warning: audio restoration pending");return Err(io::ErrorKind::Other.into())}}
 eprintln!("{}: verified audio routes {complete}/{}",if is_test{"Local audio setup test (no emergency)"}else{"Local emergency warning"},targets.len());
 if complete>0&&isolated{Ok(())}else{Err(io::ErrorKind::NotConnected.into())}
}

fn play(base:&Path,playback:Playback)->io::Result<()>{
 if !playback.allowed(){return Err(io::ErrorKind::PermissionDenied.into())}
 let is_test=playback.is_test();
 let event=match playback{Playback::Warning{p,..}=>p["event"].as_str().unwrap_or("Emergency weather warning"),Playback::Diagnostic=>playback.event()};
 let title=if is_test{"Audio setup test — NO EMERGENCY"}else{"Emergency weather warning"};
 if is_test {eprintln!("{title}: diagnostic will not mute any stream");}else{let _=Command::new("/usr/bin/timeout").args(["3s","/usr/bin/notify-send","--urgency=critical","--app-name=NWS Alert",title,event]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();}
 let targets=output_targets()?;
 let bytes=sound(base,is_test)?;
 let (duration,ext)=if is_test{(Duration::from_secs(16),"wav")}else{(Duration::from_millis(10500),"ogg")};
 let path=base.join(format!(".nws-alert-{}.{ext}",std::process::id()));
 let mut f=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
 let result=(||{f.write_all(&bytes)?;f.flush()?;drop(f);checked_play(&path,&targets,base,duration,playback)})();
 let _=fs::remove_file(path);result
}

#[cfg(test)]
mod tests {
 use super::*;use serde_json::json;
 fn fixture()->(Value,f64){
  let now=timestamp("2026-12-23T18:50:00Z").unwrap();
  (json!({"type":"FeatureCollection","features":[{"type":"Feature","properties":{
   "id":"test-id","event":"Tornado Warning","severity":"Extreme","urgency":"Immediate","status":"Actual","messageType":"Alert","geocode":{"UGC":["ZZC001"],"SAME":[]},"category":"Met","sender":"w-nws.webmaster@noaa.gov","certainty":"Observed","sent":"2026-12-23T18:49:00Z","effective":"2026-12-23T18:49:00Z","expires":"2026-12-23T19:00:00Z","ends":null,"references":[]}}]}),now)
 }
 #[test] fn official_recording_requires_actual_fresh_qualified_wea(){
  let (mut doc,now)=fixture();
  let p=&mut doc["features"][0]["properties"];
  assert!(official_signal_allowed(p,now,now)); // optional WEA marker absent on valid tornado
  p["event"]=json!("Severe Thunderstorm Warning");assert!(!official_signal_allowed(p,now,now));
  p["parameters"]=json!({"thunderstormDamageThreat":["DESTRUCTIVE"]});assert!(official_signal_allowed(p,now,now));
  p["event"]=json!("Wind Advisory");assert!(!official_signal_allowed(p,now,now));
  p["event"]=json!("Tornado Warning");
  p["parameters"]=json!({"WEAHandling":["Imminent Threat"]});
  assert!(official_signal_allowed(p,now,now));
  assert!(!official_signal_allowed(p,now-60.,now));
  p["parameters"]["BLOCKCHANNEL"]=json!(["CMAS"]);assert!(!official_signal_allowed(p,now,now));
  p["parameters"].as_object_mut().unwrap().remove("BLOCKCHANNEL");
  p["parameters"]["WEAHandling"]=json!(["Public Safety"]);assert!(!official_signal_allowed(p,now,now));
  p["parameters"]=json!({});assert!(official_signal_allowed(p,now,now));
  p["status"]=json!("Test");assert!(!official_signal_allowed(p,now,now));
  p["status"]=json!("Actual");p["event"]=json!("Tornado Watch");assert!(!official_signal_allowed(p,now,now));
 }
 #[test] fn stream_graph_rejects_notification_mute_wrong_output_and_unlinked(){
  let graph=json!([
   {"id":10,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":"headphones","media.class":"Audio/Sink"},"params":{"Props":[{"mute":false,"softMute":false,"volume":1.0,"channelVolumes":[1.0,1.0]}]}}},
   {"id":20,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"node.name":"nws-alert-local","application.id":"org.nwsalert.local","media.role":"Alarm"},"params":{"Props":[{"mute":false,"softMute":false,"volume":1.0,"channelVolumes":[1.0]}]}}},
   {"type":"PipeWire:Interface:Link","info":{"output-node-id":20,"input-node-id":10,"state":"active"}}
  ]);
  assert!(graph_ready(&graph,"headphones"));
  let mut sinkmuted=graph.clone();sinkmuted[0]["info"]["params"]["Props"][0]["mute"]=json!(true);assert!(!graph_ready(&sinkmuted,"headphones"));
  let mut lowgain=graph.clone();lowgain[1]["info"]["params"]["Props"][0]["volume"]=json!(0.65);assert!(!graph_ready(&lowgain,"headphones"));
  let mut muted=graph.clone();muted[1]["info"]["params"]["Props"][0]["mute"]=json!(true);assert!(!graph_ready(&muted,"headphones"));
  let mut soft=graph.clone();soft[1]["info"]["params"]["Props"][0]["softMute"]=json!(true);assert!(!graph_ready(&soft,"headphones"));
  let mut wrong=graph.clone();wrong[2]["info"]["input-node-id"]=json!(99);assert!(!graph_ready(&wrong,"headphones"));
  let mut notif=graph.clone();notif[1]["info"]["props"]["media.role"]=json!("Notification");assert!(!graph_ready(&notif,"headphones"));
  assert!(!graph_ready(&json!([graph[0].clone(),graph[1].clone()]),"headphones"));
 }
 #[test] fn multiple_local_sinks_strictly_select_and_deduplicate(){
  let mk=|name:&str,api:&str,bus:&str,muted:bool,vol:u64,available:&str|json!({"name":name,"properties":{"device.api":api,"device.bus":bus},"mute":muted,"volume":{"front-left":{"value":vol}},"active_port":"port","ports":[{"name":"port","availability":available}]});
  let one=mk("alsa_output.usb-headphone","alsa","usb",false,65536,"availability unknown");
  let two=mk("bluez_output.headset","bluez5","bluetooth",false,65536,"available");
  let doc=json!([one.clone(),two.clone(),one,mk("alsa_output.muted","alsa","pci",true,65536,"available"),mk("alsa_output.zero","alsa","pci",false,0,"available"),mk("alsa_output.unplugged","alsa","pci",false,65536,"not available"),mk("network_output.remote","alsa","pci",false,65536,"available"),mk("bluez_output.not-local","bluez5","network",false,65536,"available"),mk("alsa_output.invalid name","alsa","usb",false,65536,"available")]);
  assert_eq!(available_sinks(&doc,|_,_|false),Some(vec!["alsa_output.usb-headphone".into(),"bluez_output.headset".into()]));
  assert_eq!(available_sinks(&Value::Null,|_,_|false),None);
 }
 #[test] fn display_routes_use_exact_pcm_and_do_not_reintroduce_phantoms(){
  let elm=(0..20).map(|i|if i==0{"0x10"}else{"0x00"}).collect::<Vec<_>>().join(",");
  let controls=display_controls(&format!("numid=1,iface=CARD,name='HDMI/DP,pcm=3 Jack'\n  : values=on\nnumid=2,iface=PCM,name='ELD',device=3\n  : values={elm}\nnumid=7,iface=CARD,name='HDMI/DP,pcm=7 Jack'\n  : values=off\nnumid=8,iface=PCM,name='ELD',device=7\n  : values=\nnumid=9,iface=CARD,name='HDMI/DP,pcm=8 Jack'\n  : values=on\n"));
  assert!(display_pcm_ready(&controls,3));assert!(!display_pcm_ready(&controls,7));assert!(!display_pcm_ready(&controls,8));assert!(!display_pcm_ready(&controls,99));
  let sink=|name:&str,card:u32,device:u32|json!({"name":name,"properties":{"device.api":"alsa","alsa.name":"HDMI 0","alsa.card":card.to_string(),"api.alsa.pcm.card":card.to_string(),"alsa.device":device.to_string(),"api.alsa.path":format!("hw:{card},{device}")},"mute":false,"volume":{"front-left":{"value":65536}},"ports":[]});
  let good=sink("alsa_output.nvidia.pro-output-3",1,3);
  let phantom=sink("alsa_output.radeon.pro-output-3",2,3);
  let off=sink("alsa_output.nvidia.pro-output-7",1,7);
  let mut ambiguous=sink("alsa_output.nvidia.pro-output-8",1,8);ambiguous["properties"]["api.alsa.pcm.card"]=json!("2");
  let analog=json!({"name":"alsa_output.usb.analog-stereo","properties":{"device.api":"alsa","alsa.name":"USB Audio"},"mute":false,"volume":{"front-left":{"value":65536}}});
  let doc=json!([good,phantom,off,ambiguous,analog]);
  assert_eq!(available_sinks(&doc,|c,d|c==1&&display_pcm_ready(&controls,d)),Some(vec!["alsa_output.nvidia.pro-output-3".into(),"alsa_output.usb.analog-stereo".into()]));
 }
 #[test] fn independently_verified_routes_detect_wrong_target_without_stopping_sibling(){
  let sink=|id,name|json!({"id":id,"type":"PipeWire:Interface:Node","info":{"props":{"node.name":name,"media.class":"Audio/Sink"},"params":{"Props":[{"mute":false,"softMute":false,"volume":1.0,"channelVolumes":[1.0]}]}}});
  let stream=|id,name|json!({"id":id,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"node.name":name,"application.id":"org.nwsalert.local","media.role":"Alarm"},"params":{"Props":[{"mute":false,"softMute":false,"volume":1.0,"channelVolumes":[1.0]}]}}});
  let link=|from,to|json!({"type":"PipeWire:Interface:Link","info":{"output-node-id":from,"input-node-id":to,"state":"active"}});
  let mut graph=json!([sink(1,"alsa_output.a"),sink(2,"bluez_output.b"),stream(3,"nws-alert-local-0"),stream(4,"nws-alert-local-1"),link(3,1),link(4,2)]);
  assert!(graph_ready_for(&graph,"alsa_output.a","nws-alert-local-0"));
  assert!(graph_ready_for(&graph,"bluez_output.b","nws-alert-local-1"));
  graph[5]["info"]["input-node-id"]=json!(1);
  assert!(graph_ready_for(&graph,"alsa_output.a","nws-alert-local-0"));
  assert!(!graph_ready_for(&graph,"bluez_output.b","nws-alert-local-1"));
  assert!(alarm_props("nws-alert-local-1").contains("node.dont-reconnect = true"));
 }
 #[test] fn output_readiness_never_claims_muted_or_zero(){
  assert!(route_ready(b"Mute: no",b"Volume: 100%"));
  assert!(!route_ready(b"Mute: yes",b"Volume: 100%"));
  assert!(!route_ready(b"Mute: no",b"Volume: 0%"));
  assert!(!route_ready(b"",b""));
 }
 #[test] fn only_real_current_local_immediate_emergency(){
  let (v,now)=fixture();assert_eq!(candidates(&v,now).len(),1);
  for (k,x) in [("status","Test"),("status","Exercise"),("messageType","Cancel"),("category","Other"),("sender","evil@example.com"),("event","Tornado Watch"),("event","Wind Advisory"),("urgency","Expected"),("certainty","Possible"),("severity","Moderate"),("sent","2026-12-23T18:51:00Z"),("effective","2026-12-23T18:51:00Z"),("expires","2026-12-23T18:49:59Z")]{
   let mut bad=v.clone();bad["features"][0]["properties"][k]=json!(x);
   assert!(candidates(&bad,now).is_empty(),"{k} {x}");
  }
  let mut bad=v.clone();bad["features"][0]["properties"]["geocode"]["UGC"]=json!(["TNC189"]);
  assert!(candidates(&bad,now).is_empty());
  assert!(candidates(&Value::Null,now).is_empty());
  assert!(candidates(&v,now+601.).is_empty());
 }
 #[test] fn dedup_references_allow_meaningful_escalation_and_separate_warning(){
  let mut heard=BTreeMap::new();heard.insert("prior".into(),(100,1));
  assert!(already_heard(&heard,"prior",&[],1));
  assert!(already_heard(&heard,"update",&["prior".into()],1));
  assert!(!already_heard(&heard,"update",&["prior".into()],3));
  assert!(!already_heard(&heard,"different",&[],1));
  heard.retain(|_,v|v.0>101);
  assert!(!already_heard(&heard,"prior",&[],1));
 }
 #[test] fn impact_based_thresholds(){
  let (mut v,now)=fixture();let p=&mut v["features"][0]["properties"];
  p["event"]=json!("Severe Thunderstorm Warning");assert!(!eligible(p,now));
  p["parameters"]["thunderstormDamageThreat"]=json!(["DESTRUCTIVE"]);assert!(eligible(p,now));
  p["parameters"]["thunderstormDamageThreat"]=json!(["CONSIDERABLE"]);assert!(!eligible(p,now));
  p["event"]=json!("Flash Flood Warning");assert!(!eligible(p,now));
  p["parameters"]["flashFloodDamageThreat"]=json!(["CONSIDERABLE"]);assert!(eligible(p,now));
  p["parameters"]["flashFloodDamageThreat"]=json!(["CATASTROPHIC"]);assert!(eligible(p,now));
 }
}

#[test]fn stopped_worker_reports_failure_without_audio(){
 let (tx,_rx)=std::sync::mpsc::sync_channel(2);
 let worker=std::thread::spawn(||{});
 while !worker.is_finished(){std::thread::yield_now();}
 let alarm=Alarm(tx,worker);
 assert_eq!(alarm.check().unwrap_err().kind(),io::ErrorKind::BrokenPipe);
}

#[test] fn invalid_wav_rejected_without_audio(){assert!(validate_wav(&[]).is_err());assert!(validate_wav(&[0;44]).is_err());}

#[test]fn diagnostics_yield_to_foreign_alarms_without_muting(){
 let node=|name:&str,app:&str,role:&str|serde_json::json!({"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Stream/Output/Audio","node.name":name,"application.id":app,"media.role":role}}});
 let own=vec!["nws-alert-diagnostic-fixture-0".to_string()];
 let ours=node(&own[0],TEST_APP,"Alarm");
 let media=node("regular-playback","music-app","Music");
 assert!(diagnostic_clear(&serde_json::json!([ours.clone(),media.clone()]),&own));
 assert!(!diagnostic_clear(&serde_json::json!([ours.clone(),node("other-warning",REAL_APP,"Alarm")]),&own));
 assert!(!diagnostic_clear(&serde_json::json!([ours.clone(),node("other-warning","foreign.application","alarm")]),&own));
 assert!(!diagnostic_clear(&serde_json::json!([ours.clone(),node("another-diagnostic",TEST_APP,"Alarm")]),&own));
 assert!(!diagnostic_clear(&serde_json::Value::Null,&own));
}

#[test]fn exact_aosp_asset_hash_without_decoding_or_playing(){
 for (key,size,expected) in [("AOSP_ORIGINAL_FIXTURE",OFFICIAL_BYTES,OFFICIAL_HASH),("ORDINARY_DIAGNOSTIC_FIXTURE",DIAGNOSTIC_BYTES,DIAGNOSTIC_HASH)]{
  if let Ok(path)=std::env::var(key){let mut bytes=fs::read(path).unwrap();assert!(exact_hash(&bytes,size,expected));bytes[0]^=1;assert!(!exact_hash(&bytes,size,expected));}
 }
 assert!(!exact_hash(&[0;32],OFFICIAL_BYTES,OFFICIAL_HASH));assert_ne!(OFFICIAL_HASH,DIAGNOSTIC_HASH);
}
