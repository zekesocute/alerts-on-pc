use serde_json::{Value,json,Map};
use serde::{Deserialize,Deserializer,de::{self,Visitor,MapAccess,SeqAccess}};
use std::{io::{self,Read},sync::{LazyLock,OnceLock},time::{Duration,Instant,SystemTime}};
mod emergency;mod exclusive;mod visual;mod setup;
static ISO:LazyLock<regex::Regex>=LazyLock::new(||regex::Regex::new(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})[T ]([0-9]{2}):([0-9]{2}):([0-9]{2})(?:\.([0-9]{1,6}))?(Z|[+-][0-9]{2}:[0-9]{2})\z").unwrap());
fn leap(y:i32)->bool{y%4==0&&(y%100!=0||y%400==0)}
pub(super) fn timestamp(s:&str)->Option<f64>{
 if s.len()>35{return None}
 let m=ISO.captures(s)?;
 let n=|i:usize|m.get(i)?.as_str().parse::<i32>().ok();
 let (y,mo,d,h,mi,sec)=(n(1)?,n(2)?,n(3)?,n(4)?,n(5)?,n(6)?);
 let daymax=match mo{2=>if leap(y){29}else{28},4|6|9|11=>30,1|3|5|7|8|10|12=>31,_=>return None};
 if y<1||!(1..=daymax).contains(&d)||h>23||mi>59||sec>59{return None}
 let mut tm:libc::tm=unsafe{std::mem::zeroed()};
 tm.tm_year=y-1900;tm.tm_mon=mo-1;tm.tm_mday=d;tm.tm_hour=h;tm.tm_min=mi;tm.tm_sec=sec;
 let base=unsafe{libc::timegm(&mut tm)};
 let z=m.get(8)?.as_str();
 let offset=if z=="Z"{0}else{let zh=z[1..3].parse::<i32>().ok()?;let zm=z[4..6].parse::<i32>().ok()?;if zh>23||zm>59{return None}let k=if z.starts_with('-'){-1}else{1};k*(zh*3600+zm*60)};
 let frac=m.get(7).map(|x|format!("0.{}",x.as_str()).parse::<f64>().unwrap()).unwrap_or(0.);
 Some(base as f64-offset as f64+frac)
}
const ALERT_CAP:usize=1024*1024;
const ALERT_TTL:f64=120.;
const ALERT_MAX:usize=256;
#[derive(Clone,Debug)]
struct Alert { id:String,event:String,severity:&'static str,urgency:&'static str,end:f64 }
#[derive(Clone,Debug)]
struct AlertSample { checked:f64,alerts:Vec<Alert> }
fn severity(s:&str)->Option<(&'static str,u8)> {Some(match s {"Extreme"=>("Extreme",5),"Severe"=>("Severe",4),"Moderate"=>("Moderate",3),"Minor"=>("Minor",2),"Unknown"=>("Unknown",1),_=>return None})}
fn urgency(s:&str)->Option<(&'static str,u8)> {Some(match s {"Immediate"=>("Immediate",5),"Expected"=>("Expected",4),"Future"=>("Future",3),"Past"=>("Past",2),"Unknown"=>("Unknown",1),_=>return None})}
fn matching_geocode(p:&Value)->Option<bool> {
 let g=p.get("geocode")?.as_object()?;
 let ugc=g.get("UGC")?.as_array()?;
 if ugc.iter().any(|x|x.as_str().is_none()){return None}
 let same=match g.get("SAME"){None|Some(Value::Null)=>None,Some(v)=>Some(v.as_array()?)};
 if same.is_some_and(|a|a.iter().any(|x|x.as_str().is_none_or(|s|s.len()!=6||!s.bytes().all(|b|b.is_ascii_digit())))){return None}
 #[cfg(test)]
 let _=AREA.get_or_init(||Area{ugc:vec!["ZZC001".into()],zones:vec!["ZZZ001".into()],same:vec!["099001".into()],contact:"fixture.invalid".into(),outputs:vec![]});
 let area=AREA.get()?;
 let county_match=ugc.iter().any(|s|s.as_str().is_some_and(|s|area.ugc.iter().any(|x|x==s)));
 let local_same=same.is_some_and(|a|a.iter().any(|s|s.as_str().is_some_and(|s|area.same.iter().any(|x|x==s))));
 let mapped_zone=ugc.iter().any(|s|s.as_str().is_some_and(|s|area.zones.iter().any(|x|x==s)));
 // Official county-scoped query returns zone alerts intersecting the county.
 // SAME is authoritative when present; the official local crosswalk is a
 // fallback only for an absent/empty SAME list. Never override contradictory SAME.
 Some(county_match||local_same||(same.is_none_or(|a|a.is_empty())&&mapped_zone))
}
fn alerts(v:&Value,checked:f64)->Option<AlertSample>{
 if !checked.is_finite()||checked<0.||v["type"]!="FeatureCollection"||v.get("pagination").is_some_and(|p|!p.is_null()){return None}
 let features=v["features"].as_array().filter(|x|x.len()<=256)?;
 let mut out=Vec::<Alert>::new();
 for feature in features {
  let p=&feature["properties"];
  if !matching_geocode(p)?{continue}
  match p["status"].as_str()?{"Actual"=>{},"Exercise"|"System"|"Test"|"Draft"=>continue,_=>return None}
  match p["messageType"].as_str()?{"Alert"|"Update"=>{},"Cancel"|"Ack"|"Error"=>continue,_=>return None}
  let event=p["event"].as_str().filter(|x|!x.is_empty()&&x.len()<=80&&x.trim()==*x&&x.bytes().all(|b|b.is_ascii_alphanumeric()||b==b' '||b==b'-'||b==b'/'))?;
  let id=p["id"].as_str().filter(|x|!x.is_empty()&&x.len()<=512)?;
  let effective=timestamp(p["effective"].as_str()?)?;
  let expires=timestamp(p["expires"].as_str()?)?;
  let ends=match p.get("ends"){None|Some(Value::Null)=>expires,Some(x)=>timestamp(x.as_str()?)?};
  let end=expires.min(ends);
  if end<=checked{continue}
  if effective>checked+60.||end-effective>60.*86400.||end<=effective{return None}
  let (sev,_)=severity(p["severity"].as_str()?)?;
  let (urg,_)=urgency(p["urgency"].as_str()?)?;
  if let Some(prior)=out.iter().find(|a|a.id==id) {
   if prior.event!=event||prior.severity!=sev||prior.urgency!=urg||prior.end!=end{return None}
   continue;
  }
  out.push(Alert{id:id.into(),event:event.into(),severity:sev,urgency:urg,end});
 }
 out.sort_by(|a,b|severity(b.severity).unwrap().1.cmp(&severity(a.severity).unwrap().1).then(urgency(b.urgency).unwrap().1.cmp(&urgency(a.urgency).unwrap().1)).then(a.event.cmp(&b.event)).then(a.id.cmp(&b.id)));
 Some(AlertSample{checked,alerts:out})
}
impl AlertSample{
 fn current(&self,now:f64)->Option<Value>{
  if !(0.0..ALERT_TTL).contains(&(now-self.checked)){return None}
  let active=self.alerts.iter().filter(|a|a.end>now).collect::<Vec<_>>();
  Some(json!({"checked_at_ms":(self.checked*1000.) as i64,"valid_until_ms":((self.checked+ALERT_TTL)*1000.) as i64,
    "items":active.iter().take(ALERT_MAX).map(|a|json!({"event":a.event,"severity":a.severity,"urgency":a.urgency,"end_ms":(a.end*1000.) as i64})).collect::<Vec<_>>(),"more":active.len().saturating_sub(ALERT_MAX)}))
 }
}
pub(crate) struct Unique(pub(crate) Value);
impl<'de> Deserialize<'de> for Unique{
 fn deserialize<D:Deserializer<'de>>(d:D)->Result<Self,D::Error>{
  struct V;
  impl<'de> Visitor<'de> for V{
   type Value=Unique;
   fn expecting(&self,f:&mut std::fmt::Formatter)->std::fmt::Result{f.write_str("bounded JSON with unique object keys")}
   fn visit_map<M:MapAccess<'de>>(self,mut m:M)->Result<Unique,M::Error>{let mut o=Map::new();while let Some((k,Unique(v)))=m.next_entry::<String,Unique>()?{if o.insert(k,v).is_some(){return Err(de::Error::custom("duplicate field"))}}Ok(Unique(Value::Object(o)))}
   fn visit_seq<S:SeqAccess<'de>>(self,mut seq:S)->Result<Unique,S::Error>{let mut a=vec![];while let Some(Unique(v))=seq.next_element()?{a.push(v);}Ok(Unique(json!(a)))}
   fn visit_bool<E:de::Error>(self,v:bool)->Result<Unique,E>{Ok(Unique(json!(v)))}
   fn visit_i64<E:de::Error>(self,v:i64)->Result<Unique,E>{Ok(Unique(json!(v)))}
   fn visit_u64<E:de::Error>(self,v:u64)->Result<Unique,E>{Ok(Unique(json!(v)))}
   fn visit_f64<E:de::Error>(self,v:f64)->Result<Unique,E>{if !v.is_finite(){return Err(E::custom("not finite"))}Ok(Unique(json!(v)))}
   fn visit_str<E:de::Error>(self,v:&str)->Result<Unique,E>{Ok(Unique(json!(v)))}
   fn visit_unit<E:de::Error>(self)->Result<Unique,E>{Ok(Unique(Value::Null))}
  }
  d.deserialize_any(V)
 }
}

struct Area { ugc: Vec<String>, zones: Vec<String>, same: Vec<String>, contact: String, outputs: Vec<String> }
static AREA:OnceLock<Area>=OnceLock::new();
const INTERVAL:Duration=Duration::from_secs(30);
fn invalid()->io::Error {io::ErrorKind::InvalidData.into()}
fn config(base:&std::path::Path)->io::Result<Area>{
 use std::os::unix::fs::{MetadataExt,OpenOptionsExt};
 let uid=unsafe{libc::geteuid()};
 let m=std::fs::symlink_metadata(base)?;
 if uid==0||!m.is_dir()||m.uid()!=uid||m.mode()&0o777!=0o700||base.canonicalize()?!=base{return Err(invalid())}
 let f=std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(base.join("config.json"))?;
 let m=f.metadata()?;if !m.is_file()||m.nlink()!=1||m.uid()!=uid||m.mode()&0o777!=0o600{return Err(invalid())}
 let mut b=Vec::new();f.take(4097).read_to_end(&mut b)?;
 if !(1..=4096).contains(&b.len()){return Err(invalid())}
 let v=serde_json::from_slice::<Unique>(&b).map_err(|_|invalid())?.0;
 let obj=v.as_object().filter(|x|x.len()==5).ok_or_else(invalid)?;
 let list=|key:&str|obj.get(key)?.as_array()?.iter().map(|x|x.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>();
 let c=Area{ugc:list("ugc").ok_or_else(invalid)?,zones:list("zones").ok_or_else(invalid)?,same:list("same").ok_or_else(invalid)?,contact:v["contact"].as_str().ok_or_else(invalid)?.to_owned(),outputs:list("outputs").ok_or_else(invalid)?};
 let geo=regex::Regex::new(r"\A[A-Z]{2}C[0-9]{3}\z").unwrap();
 if c.outputs.len()>32||c.outputs.iter().any(|x|!emergency::valid_sink_name(x)){return Err(invalid())}
 let zone=regex::Regex::new(r"\A[A-Z]{2}Z[0-9]{3}\z").unwrap();
 if c.zones.len()>32||c.zones.iter().any(|z|!zone.is_match(z)){return Err(invalid())}
 if !(1..=8).contains(&c.ugc.len())||c.same.len()>8||c.ugc.iter().any(|s|!geo.is_match(s))||c.same.iter().any(|s|s.len()!=6||!s.bytes().all(|x|x.is_ascii_digit()))||!(3..=160).contains(&c.contact.len())||!c.contact.bytes().all(|x|(33..127).contains(&x)){return Err(invalid())}
 Ok(c)
}
// NWS Geolocation Guide §5.1–5.2: querying county C identifiers
// returns county alerts and mapped zones, while Z queries omit county warnings.
fn county_alert_url(c:&Area)->String{format!("https://api.weather.gov/alerts/active?zone={}",c.ugc.join(","))}
pub(super) fn run()->io::Result<()> {
 use std::os::fd::AsRawFd;
 let mut args=std::env::args_os().skip(1);
 let mode=args.next().and_then(|x|x.into_string().ok()).ok_or_else(invalid)?;
 if !matches!(mode.as_str(),"--run"|"--test-audio"|"--restore-audio"|"--setup"){return Err(invalid())}
 let base=match args.next(){Some(p)=>std::path::PathBuf::from(p),None if mode=="--setup"=>std::path::PathBuf::from(std::env::var_os("HOME").ok_or_else(invalid)?).join(".config/nws-alert"),None=>return Err(invalid())};
 if args.next().is_some(){return Err(invalid())}
 if mode=="--setup"{return setup::run(&base)}
 let c=config(&base)?;
 let url=county_alert_url(&c);
 let ua=format!("Local Emergency Alerts/1.0 ({})",c.contact);
 AREA.set(c).map_err(|_|invalid())?;
 use std::os::unix::fs::{MetadataExt,OpenOptionsExt};
 let lock=std::fs::OpenOptions::new().read(true).write(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(base.join("instance.lock"))?;
 let meta=lock.metadata()?;
 if !meta.is_file()||meta.uid()!=unsafe{libc::geteuid()}||meta.nlink()!=1||meta.mode()&0o777!=0o600||unsafe{libc::flock(lock.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)}!=0{return Err(invalid())}
 if mode=="--restore-audio" {return if exclusive::recover(&base){Ok(())}else{Err(io::ErrorKind::Other.into())}}
 if mode=="--test-audio" {if exclusive::pending(&base){return Err(io::Error::new(io::ErrorKind::Interrupted,"Audio restoration is pending; diagnostic refused"))}return emergency::test_audio(&base)}
 emergency::validate_sound(&base)?;
 let client=reqwest::blocking::Client::builder().https_only(true).redirect(reqwest::redirect::Policy::none()).no_proxy().pool_max_idle_per_host(0).timeout(Duration::from_secs(12)).build().map_err(|_|invalid())?;
 let mut alarm=emergency::Alarm::new(&base)?;let visual=visual::Visual::new(&base);let mut fallback=Duration::from_secs(60);
 loop {
  alarm.check()?;
  let start=Instant::now();
  let mut wait=INTERVAL;
  if let Ok(response)=client.get(&url).header("User-Agent",&ua).header("Accept","application/geo+json").send(){
   if response.status()==429{
    wait=response.headers().get(reqwest::header::RETRY_AFTER).and_then(|h|h.to_str().ok()).and_then(|s|s.parse::<u64>().ok().map(Duration::from_secs).or_else(||httpdate::parse_http_date(s).ok().and_then(|t|t.duration_since(SystemTime::now()).ok()))).unwrap_or(fallback).max(INTERVAL);
    fallback=(fallback*2).min(Duration::from_secs(300));
   } else if let Some(value)=valid_response(response) {
    fallback=Duration::from_secs(60);let checked=crate::wall();
    if alerts(&value,checked).is_some(){alarm.accept(&value,checked)?;if let Some(v)=&visual{v.accept(&value,checked);}}
   }
  }
  alarm.check()?;
  let delay=if wait>INTERVAL{wait}else{wait.saturating_sub(start.elapsed())};
  std::thread::sleep(delay);
 }
}
fn valid_response(r:reqwest::blocking::Response)->Option<Value>{
 if r.status()!=200||r.headers().get(reqwest::header::CONTENT_TYPE).and_then(|x|x.to_str().ok()).and_then(|x|x.split(';').next().map(str::trim)).is_none_or(|x|!matches!(x,"application/geo+json"|"application/json")){return None}
 if r.headers().get(reqwest::header::AGE).is_some_and(|a|a.to_str().ok().and_then(|s|s.parse::<u64>().ok()).is_none_or(|n|n>60)){return None}
 let mut b=Vec::new();r.take((ALERT_CAP+1) as u64).read_to_end(&mut b).ok()?;
 if !(1..=ALERT_CAP).contains(&b.len()){return None}
 Some(serde_json::from_slice::<Unique>(&b).ok()?.0)
}

#[test]fn alert_receipt_rejects_duplicate_keys(){assert!(serde_json::from_str::<Unique>(r#"{"a":1,"a":2}"#).is_err());}


#[test]fn county_query_and_warning_geocodes(){
 let now=timestamp("2026-12-23T18:50:00Z").unwrap();
 let _=AREA.get_or_init(||Area{ugc:vec!["ZZC001".into()],zones:vec!["ZZZ001".into()],same:vec!["099001".into()],contact:"fixture.invalid".into(),outputs:vec![]});
 assert_eq!(county_alert_url(AREA.get().unwrap()),"https://api.weather.gov/alerts/active?zone=ZZC001");
 let fixture=json!({"type":"FeatureCollection","features":[{"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]},"properties":{"id":"fixture-county","event":"Tornado Warning","severity":"Extreme","urgency":"Immediate","status":"Actual","messageType":"Alert","category":"Met","sender":"fixture@noaa.gov","certainty":"Observed","sent":"2026-12-23T18:49:00Z","effective":"2026-12-23T18:49:00Z","expires":"2026-12-23T19:00:00Z","ends":null,"geocode":{"UGC":["ZZC001"],"SAME":["099001"]}}}]});
 assert_eq!(alerts(&fixture,now).unwrap().alerts.len(),1);
 assert_eq!(emergency::candidates(&fixture,now).len(),1);
 let mut watch=fixture.clone();watch["features"][0]["geometry"]=Value::Null;watch["features"][0]["properties"]["event"]=json!("Tornado Watch");watch["features"][0]["properties"]["urgency"]=json!("Future");
 assert_eq!(alerts(&watch,now).unwrap().alerts.len(),1);assert!(emergency::candidates(&watch,now).is_empty());
 let mut zone=fixture.clone();zone["features"][0]["geometry"]=Value::Null;zone["features"][0]["properties"]["event"]=json!("Extreme Wind Warning");zone["features"][0]["properties"]["geocode"]["UGC"]=json!(["ZZZ001"]);
 assert_eq!(emergency::candidates(&zone,now).len(),1);
 zone["features"][0]["properties"]["geocode"]["UGC"]=json!(["ZZZ002"]);
 assert_eq!(emergency::candidates(&zone,now).len(),1); // mapped by authoritative SAME, even if not in static public crosswalk
 zone["features"][0]["properties"]["geocode"]["SAME"]=json!(["099003"]);
 assert_eq!(alerts(&zone,now).unwrap().alerts.len(),0);assert!(emergency::candidates(&zone,now).is_empty());
 zone["features"][0]["properties"]["geocode"]["UGC"]=json!(["ZZZ001"]);
 assert!(emergency::candidates(&zone,now).is_empty()); // contradictory SAME overrules stale alias
 zone["features"][0]["properties"]["geocode"]["SAME"]=json!({"bad":true});
 assert!(alerts(&zone,now).is_none());assert!(emergency::candidates(&zone,now).is_empty());
}

#[test]fn config_rejects_forecast_only_query(){
 use std::os::unix::fs::{DirBuilderExt,OpenOptionsExt};
 use std::io::Write;
 let root=std::env::temp_dir().join(format!("alerts-county-config-{}",std::process::id()));
 std::fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
 let path=root.join("config.json");
 let mut v=json!({"ugc":["ZZZ001"],"zones":["ZZZ001"],"same":["099001"],"contact":"fixture.invalid","outputs":[]});
 let mut f=std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).unwrap();
 f.write_all(&serde_json::to_vec(&v).unwrap()).unwrap();drop(f);
 assert!(config(&root).is_err());
 v["ugc"]=json!(["ZZC001"]);std::fs::write(&path,serde_json::to_vec(&v).unwrap()).unwrap();
 assert!(config(&root).is_ok());
 std::fs::remove_dir_all(root).unwrap();
}
