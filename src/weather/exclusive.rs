// Alarm-scoped soft mute only. Do not touch capture, device volume, or user mute.
use serde_json::Value;
use std::{collections::BTreeMap,fs::{self,OpenOptions},io::{self,Write},os::unix::fs::{MetadataExt,OpenOptionsExt},path::{Path,PathBuf},process::{Command,Stdio}};
type Nodes=BTreeMap<u64,u64>;
fn entries(d:&Value)->impl Iterator<Item=&Value>{d.as_array().into_iter().flatten()}
fn alarm(p:&Value)->bool{p["media.role"].as_str().is_some_and(|s|s.eq_ignore_ascii_case("Alarm"))||p["application.id"]=="org.nwsalert.local"&&p["node.name"].as_str().is_some_and(|s|s=="nws-alert-local"||s.strip_prefix("nws-alert-local-").is_some_and(|x|!x.is_empty()&&x.bytes().all(|b|b.is_ascii_digit())&&x.parse::<usize>().is_ok_and(|n|n<32)))}
fn props(n:&Value)->Option<&Value>{n["info"]["params"]["Props"].as_array()?.iter().find(|x|x["mute"].is_boolean()&&x["softMute"].is_boolean())}
fn identity(n:&Value)->Option<(u64,u64)>{Some((n["id"].as_u64()?,n["info"]["props"]["object.serial"].as_u64()?))}
fn competitors(d:&Value)->Option<Nodes>{
 d.as_array()?;let mut result=Nodes::new();
 for n in entries(d){
  let p=&n["info"]["props"];
  if n["type"]!="PipeWire:Interface:Node"||p["media.class"]!="Stream/Output/Audio"||alarm(p)||n["info"]["state"]!="running"{continue}
  let a=props(n)?;
  if a["mute"]==true||a["softMute"]==true{continue}
  let (id,serial)=identity(n)?;result.insert(id,serial);
 }
 Some(result)
}
fn same_node(d:&Value,id:u64,serial:u64)->Option<&Value>{
 entries(d).find(|n|n["type"]=="PipeWire:Interface:Node"&&identity(n)==Some((id,serial))&&n["info"]["props"]["media.class"]=="Stream/Output/Audio"&&!alarm(&n["info"]["props"]))
}
pub(super) fn graph()->Option<Value>{
 let out=Command::new("/usr/bin/timeout").args(["2s","/usr/bin/pw-dump"]).output().ok()?;
 if !out.status.success(){return None}serde_json::from_slice(&out.stdout).ok()
}
fn soft(id:u64,mute:bool)->io::Result<()>{
 let ok=Command::new("/usr/bin/timeout").args(["2s","/usr/bin/pw-cli","set-param",&id.to_string(),"Props",if mute{"{ softMute = true }"}else{"{ softMute = false }"}]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?.success();
 if ok{Ok(())}else{Err(io::ErrorKind::Other.into())}
}
fn ledger(base:&Path)->PathBuf{base.join("local-emergency-softmute-restore.json")}
fn load(base:&Path)->io::Result<Nodes>{
 let p=ledger(base);match fs::symlink_metadata(&p){
  Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(Nodes::new()),
  Err(e)=>Err(e),
  Ok(m)=>{
   if !m.is_file()||m.uid()!=unsafe{libc::getuid()}||m.mode()&0o077!=0||m.len()>65536{return Err(io::ErrorKind::InvalidData.into())}
   Ok(serde_json::from_slice(&fs::read(p)?)?)
  }
 }
}
fn save(base:&Path,rows:&Nodes)->io::Result<()>{
 let p=ledger(base);
 if rows.is_empty(){match fs::remove_file(p){Ok(())=>return Ok(()),Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(()),Err(e)=>return Err(e)}}
 let tmp=base.join(format!(".local-emergency-softmute-{}.tmp",std::process::id()));
 let mut f=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
 let r=(||{f.write_all(&serde_json::to_vec(rows)?)?;f.sync_all()?;drop(f);fs::rename(&tmp,&p)})();
 if r.is_err(){let _=fs::remove_file(&tmp);}r
}
fn restore(base:&Path,rows:&mut Nodes)->bool{
 if rows.is_empty(){return save(base,rows).is_ok()}
 let Some(before)=graph()else{return false};
 for (&id,&serial) in rows.iter(){
  if let Some(n)=same_node(&before,id,serial)&&props(n).is_some_and(|p|p["softMute"]==true){let _=soft(id,false);}
 }
 let Some(after)=graph()else{return false};
 rows.retain(|id,serial|same_node(&after,*id,*serial).is_some_and(|n|props(n).is_none_or(|p|p["softMute"]==true)));
 save(base,rows).is_ok()&&rows.is_empty()
}
pub(super) fn pending(base:&Path)->bool{ledger(base).exists()}
pub(super) fn recover(base:&Path)->bool{match load(base){Ok(mut rows)=>restore(base,&mut rows),Err(_)=>false}}
pub(super) struct Exclusive{base:PathBuf,rows:Nodes,enabled:bool}
impl Exclusive{
 pub(super) fn new(base:&Path)->Self{
  let enabled=if pending(base){recover(base)}else{true};
  Self{base:base.to_owned(),rows:Nodes::new(),enabled}
 }
 pub(super) fn ensure(&mut self,d:&Value)->bool{
  if !self.enabled{return false}
  let Some(new)=competitors(d)else{return false};
  if new.is_empty(){return true}
  for (&id,&serial) in &new{self.rows.insert(id,serial);}
  if save(&self.base,&self.rows).is_err(){return false}
  for (&id,&serial) in &new{
   let Some(fresh)=graph()else{return false};
   if let Some(n)=same_node(&fresh,id,serial)&&props(n).is_some_and(|p|p["mute"]==false&&p["softMute"]==false)&&soft(id,true).is_err(){return false}
  }
  graph().and_then(|x|competitors(&x)).is_some_and(|x|x.is_empty())
 }
 pub(super) fn finish(&mut self)->bool{if !self.enabled{return false}restore(&self.base,&mut self.rows)}
}
impl Drop for Exclusive{fn drop(&mut self){if self.enabled&&!self.rows.is_empty(){let _=restore(&self.base,&mut self.rows);}}}
#[cfg(test)]
mod tests{
 use super::*;use serde_json::json;
 fn node(id:u64,serial:u64,kind:&str,name:&str,mute:bool,soft:bool)->Value{
  json!({"type":"PipeWire:Interface:Node","id":id,"info":{"state":"running","props":{"media.class":kind,"node.name":name,"application.id":if name=="nws-alert-local"{"org.nwsalert.local"}else{"test"},"object.serial":serial},"params":{"Props":[{"mute":mute,"softMute":soft}]}}})
 }
 #[test]fn every_own_indexed_alarm_escaped_competitor_mute(){
  let mut a=node(1,1,"Stream/Output/Audio","nws-alert-local-0",false,false);
  a["info"]["props"]["application.id"]=json!("org.nwsalert.local");
  let mut b=a.clone();b["id"]=json!(2);b["info"]["props"]["object.serial"]=json!(2);b["info"]["props"]["node.name"]=json!("nws-alert-local-1");
  let c=node(3,3,"Stream/Output/Audio","music",false,false);
  assert_eq!(competitors(&json!([a,b,c])).unwrap(),Nodes::from([(3,3)]));
 }
 #[test]fn independently_managed_alarm_is_never_a_competitor(){
  let mut alarm=node(9,90,"Stream/Output/Audio","other-alert",false,false);
  alarm["info"]["props"]["media.role"]=json!("Alarm");
  let media=node(10,100,"Stream/Output/Audio","media",false,false);
  let doc=json!([alarm,media]);
  assert_eq!(competitors(&doc).unwrap(),Nodes::from([(10,100)]));
  assert!(same_node(&doc,9,90).is_none());
 }
 #[test]fn only_active_competing_unmuted_playback_is_selected(){
  let a=json!([node(1,9,"Stream/Output/Audio","music",false,false),node(2,10,"Stream/Output/Audio","already-muted",true,false),node(3,11,"Stream/Output/Audio","already-soft",false,true),node(4,12,"Stream/Input/Audio","microphone",false,false),node(5,13,"Audio/Sink","headphones",false,false),node(6,14,"Stream/Output/Audio","nws-alert-local",false,false)]);
  assert_eq!(competitors(&a).unwrap(),Nodes::from([(1,9)]));assert!(same_node(&a,1,9).is_some());assert!(same_node(&a,1,10).is_none());assert!(same_node(&a,6,14).is_none());assert!(same_node(&a,4,12).is_none());
  let mut b=a.clone();b[0]["info"]["params"]["Props"][0]["softMute"]=json!(true);assert!(competitors(&b).unwrap().is_empty());
  let mut c=b.clone();c.as_array_mut().unwrap().push(node(7,15,"Stream/Output/Audio","new",false,false));assert_eq!(competitors(&c).unwrap(),Nodes::from([(7,15)]));
 }
}
