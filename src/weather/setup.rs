// One-time, interactive location setup. No alerts endpoint or playback code.
use serde_json::json;
use std::{collections::{BTreeMap,BTreeSet},fs::{self,OpenOptions},io::{self,Read,Write},os::unix::fs::{DirBuilderExt,MetadataExt,OpenOptionsExt},path::Path,time::Duration};
const INDEX:&str="https://www.weather.gov/gis/ZoneCounty";
const DIRECTORY:&str="https://www.weather.gov/source/gis/Shapefiles/County/";
const MAX:usize=2*1024*1024;
const STATES:&str="AL AK AZ AR CA CO CT DE DC FL GA HI ID IL IN IA KS KY LA ME MD MA MI MN MS MO MT NE NV NH NJ NM NY NC ND OH OK OR PA RI SC SD TN TX UT VT VA WA WV WI WY AS GU MP PR VI";
fn invalid(msg:&str)->io::Error{io::Error::new(io::ErrorKind::InvalidData,msg.to_owned())}
fn state(input:&str)->Option<String>{
 let s=input.trim().to_ascii_uppercase();
 STATES.split_whitespace().any(|x|x==s).then_some(s)
}
fn name(s:&str)->String{
 s.trim().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}
fn short_name(s:&str)->String{
 let n=name(s);
 for suffix in [" county"," parish"," borough"," census area"," municipality"," city"] {
  if let Some(x)=n.strip_suffix(suffix){return x.to_owned()}
 }
 n
}
fn digits(s:&str,n:usize)->bool{s.len()==n&&s.bytes().all(|b|b.is_ascii_digit())}
#[derive(Debug,PartialEq,Eq)]
struct County {names:BTreeSet<String>,fips:String,zones:BTreeSet<String>}
fn catalog(body:&str,st:&str)->io::Result<Vec<County>>{
 let mut counties=BTreeMap::<String,County>::new();
 for line in body.lines(){
  if line.trim().is_empty(){continue}
  let fields:Vec<_>=line.split('|').map(str::trim).collect();
  if fields.len()!=11{return Err(invalid("Malformed NWS zone catalog"))}
  if fields[0]!=st{continue}
  let (zone,county,fips)=(fields[1],fields[5],fields[6]);
  if !digits(zone,3)||!digits(fips,5)||fields[4]!=format!("{st}{zone}")||county.is_empty()||county.len()>128||county.chars().any(char::is_control){return Err(invalid("Invalid county record"))}
  let entry=counties.entry(fips.to_owned()).or_insert_with(||County{names:BTreeSet::new(),fips:fips.to_owned(),zones:BTreeSet::new()});
  entry.names.insert(county.to_owned());
  entry.zones.insert(format!("{st}Z{zone}"));
 }
 let mut rows:Vec<_>=counties.into_values().collect();
 rows.sort_by(|a,b|a.names.cmp(&b.names).then(a.fips.cmp(&b.fips)));
 if rows.is_empty(){return Err(invalid("No county coverage for this state in the NWS catalog"))}
 Ok(rows)
}
// Always prefer exact full county name. A suffix-free match may be ambiguous
// (e.g. independent cities). Partial hits are suggestions, never automatic.
fn matches<'a>(rows:&'a[County],query:&str)->Vec<&'a County>{
 let q=name(query);
 if q.is_empty(){return vec![]}
 let exact:Vec<_>=rows.iter().filter(|c|c.names.iter().any(|n|name(n)==q)).collect();
 if !exact.is_empty(){return exact}
 let short:Vec<_>=rows.iter().filter(|c|c.names.iter().any(|n|short_name(n)==short_name(&q))).collect();
 if !short.is_empty(){return short}
 rows.iter().filter(|c|c.names.iter().any(|n|name(n).contains(&short_name(&q)))).collect()
}
fn zones(st:&str,c:&County)->io::Result<Vec<String>>{
 let mut result=vec![format!("{st}C{}",&c.fips[2..])];
 result.extend(c.zones.iter().cloned());
 if result.len()>32{return Err(invalid("County has too many zones; use manual setup after consulting NWS"))}
 Ok(result)
}
fn latest_catalog(index:&str,now:f64)->io::Result<String>{
 // Restrict downloads to a known official directory and the documented
 // bpDDmmmYY.dbx filename. Ignore future-effective catalogs.
 let re=regex::Regex::new(r"(?i)/source/gis/Shapefiles/County/(bp([0-9]{2})([a-z]{2,3})([0-9]{2})\.dbx)\b").unwrap();
 let mut candidates=BTreeMap::new();
 for cap in re.captures_iter(index){
  let month=match &cap[3].to_ascii_lowercase()[..]{"ja"|"jan"=>1,"fe"|"feb"=>2,"mr"|"mar"=>3,"ap"|"apr"=>4,"my"|"may"=>5,"jn"|"jun"=>6,"jl"|"jul"=>7,"au"|"aug"=>8,"se"|"sep"=>9,"oc"|"oct"=>10,"no"|"nov"=>11,"de"|"dec"=>12,_=>continue};
  let Some(date)=super::timestamp(&format!("20{}-{month:02}-{}T00:00:00Z",&cap[4],&cap[2]))else{continue};
  if date<=now{candidates.insert(date as i64,cap[1].to_ascii_lowercase());}
 }
 candidates.into_iter().next_back().map(|(_,v)|v).ok_or_else(||invalid("No effective official county-zone file found"))
}
fn fetch(client:&reqwest::blocking::Client,url:&str)->io::Result<String>{
 let r=client.get(url).header("Accept","text/plain, text/html").send().map_err(|_|invalid("Could not reach the official NWS catalog"))?;
 if !r.status().is_success(){return Err(invalid("Official NWS catalog returned an error"))}
 let mut bytes=vec![];r.take((MAX+1) as u64).read_to_end(&mut bytes)?;
 if bytes.is_empty()||bytes.len()>MAX{return Err(invalid("County-zone catalog size invalid"))}
 String::from_utf8(bytes).map_err(|_|invalid("County-zone catalog is not valid UTF-8"))
}
fn check_base(base:&Path)->io::Result<bool>{
 let uid=unsafe{libc::geteuid()};
 if uid==0||!base.is_absolute(){return Err(invalid("Use an absolute private user configuration directory; do not run as root"))}
 match fs::symlink_metadata(base){
  Ok(m)=>if !m.is_dir()||m.uid()!=uid||m.mode()&0o777!=0o700||base.canonicalize()?!=base{return Err(invalid("Config directory must be owned by you and mode 0700, with no symlinks"))},
  Err(e) if e.kind()==io::ErrorKind::NotFound=>{
   let parent=base.parent().ok_or_else(||invalid("Missing config parent"))?;
   if parent.canonicalize()?!=parent{return Err(invalid("Config parent must be canonical"))}
   let m=fs::symlink_metadata(parent)?;
   if !m.is_dir()||m.uid()!=uid||m.mode()&0o022!=0{return Err(invalid("Config parent must be owned by you and not group/world writable"))}
   return Ok(false)
  },
  Err(e)=>return Err(e)
 }
 match fs::symlink_metadata(base.join("config.json")){
  Ok(_)=>Err(io::Error::new(io::ErrorKind::AlreadyExists,"Config already exists; stop the service and back it up before configuring a new location.")),
  Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(true),
  Err(e)=>Err(e)
 }
}
fn save(base:&Path,data:&serde_json::Value)->io::Result<()>{
 if !check_base(base)?{fs::DirBuilder::new().mode(0o700).create(base)?;}
 check_base(base)?;
 // Atomic install with hard-link no-clobber: never overwrite an existing
 // config, including one created during setup. Only private files committed.
 let tmp=base.join(format!(".setup-{}.tmp",std::process::id()));
 let dest=base.join("config.json");
 let mut f=OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&tmp)?;
 let result=(||{
  serde_json::to_writer_pretty(&mut f,data)?;f.write_all(b"\n")?;f.sync_all()?;drop(f);
  fs::hard_link(&tmp,&dest)
 })();
 let _=fs::remove_file(tmp);result
}
fn prompt(label:&str)->io::Result<String>{
 print!("{label}");io::stdout().flush()?;
 let mut s=String::new();
 if io::stdin().read_line(&mut s)?==0{return Err(io::ErrorKind::UnexpectedEof.into())}
 if s.len()>256{return Err(invalid("Input too long"))}
 Ok(s.trim().to_owned())
}
pub(super) fn run(base:&Path)->io::Result<()>{
 use std::io::IsTerminal;
 if !io::stdin().is_terminal()||!io::stdout().is_terminal(){return Err(invalid("Run setup in a terminal"))}
 check_base(base)?;
 println!("Alerts on PC — location setup. County coverage is approximate, not address-level.");
 let st=state(&prompt("U.S. state or territory (two-letter abbreviation): ")?).ok_or_else(||invalid("Invalid U.S. state/territory abbreviation"))?;
 let county=prompt("County, parish, borough, or equivalent name: ")?;
 if county.is_empty()||county.chars().any(char::is_control){return Err(invalid("Enter a county name"))}
 let contact=prompt("Contact identifier to share with NWS via User-Agent (email or contact URL): ")?;
 if !(3..=160).contains(&contact.len())||!contact.bytes().all(|x|(33..127).contains(&x)){return Err(invalid("Enter a valid contact without spaces"))}
 println!("Fetching the public county-zone catalog from weather.gov. Your county is matched locally.");
 let client=reqwest::blocking::Client::builder().https_only(true).redirect(reqwest::redirect::Policy::none()).no_proxy().timeout(Duration::from_secs(20)).user_agent("Alerts on PC location setup/1.0").build().map_err(|_|invalid("Unable to initialize HTTPS client"))?;
 let index=fetch(&client,INDEX)?;
 let file=latest_catalog(&index,crate::wall())?;
 let raw=fetch(&client,&format!("{DIRECTORY}{file}"))?;
 let rows=catalog(&raw,&st)?;
 let choices=matches(&rows,&county);
 if choices.is_empty(){return Err(invalid("No matching county. Check spelling and state; no changes made"))}
 println!("Matching county choices (confirm the correct county/equivalent):");
 for (i,c) in choices.iter().enumerate(){println!("  {}. {}, {} (FIPS {})",i+1,c.names.iter().cloned().collect::<Vec<_>>().join(" / "),st,c.fips);}
 let choice=prompt("Choose the number (or cancel with Enter): ")?.parse::<usize>().ok().and_then(|i|i.checked_sub(1)).and_then(|i|choices.get(i)).ok_or_else(||invalid("No location selected; no changes made"))?;
 let ugc=zones(&st,choice)?;
 println!("Selected: {}, {}. County query code and locally matched forecast zones: {}",choice.names.iter().cloned().collect::<Vec<_>>().join(" / "),st,ugc.join(", "));
 println!("These are county-level alerts and may include nearby areas. Contact is sent only to NWS in normal operation. Config will be private.");
 if prompt("Save this configuration? [y/N]: ")?.to_ascii_lowercase()!="y"{println!("Cancelled. No config written.");return Ok(())}
 save(base,&json!({"ugc":[ugc[0]],"zones":&ugc[1..],"same":[format!("0{}",choice.fips)],"contact":contact,"outputs":[]}))?;
 println!("Location saved. Complete audio setup and physical tests before enabling alerts.");
 Ok(())
}
#[cfg(test)]
mod tests{
 use super::*;
 const FIX:&str="VA|001|ZZZ|Zone One|VA001|Example County|51001|E|n|0|0\nVA|002|ZZZ|Zone Two|VA002|Example County|51001|E|n|0|0\nVA|003|ZZZ|Zone Three|VA003|Example City|51501|E|n|0|0\nKS|004|ZZZ|Zone Four|KS004|Example|20001|C|n|0|0\n";
 #[test]fn exact_state_and_matching(){assert_eq!(state("va"),Some("VA".into()));assert_eq!(state("ZZ"),None);assert_eq!(state("Virginia"),None);let c=catalog(FIX,"VA").unwrap();let m=matches(&c,"example county");assert_eq!(m.len(),1);assert_eq!(zones("VA",m[0]).unwrap(),["VAC001","VAZ001","VAZ002"]);}
 #[test]fn multiple_catalog_names_same_fips(){let input="FL|001|ZZZ|Zone One|FL001|Upper Keys in Example|12001|E|n|0|0\nFL|002|ZZZ|Zone Two|FL002|Lower Keys in Example|12001|E|n|0|0\n";let r=catalog(input,"FL").unwrap();let m=matches(&r,"Example County");assert_eq!(m.len(),1);assert_eq!(m[0].names.len(),2);assert_eq!(zones("FL",m[0]).unwrap(),["FLC001","FLZ001","FLZ002"]);}
 #[test]fn ambiguous_and_missing(){let c=catalog(FIX,"VA").unwrap();assert_eq!(matches(&c,"Example").len(),2);assert!(matches(&c,"Nowhere").is_empty());assert!(matches(&c,"").is_empty());assert!(catalog(FIX,"NY").is_err());}
 #[test]fn bad_catalog_and_dates(){assert!(catalog("bad","VA").is_err());assert!(catalog(&FIX.replace("VA001","VA999"),"VA").is_err());let now=super::super::timestamp("2026-12-01T00:00:00Z").unwrap();assert_eq!(latest_catalog("/source/gis/Shapefiles/County/bp18mr25.dbx /source/gis/Shapefiles/County/bp16ap26.dbx /source/gis/Shapefiles/County/bp01ja27.dbx",now).unwrap(),"bp16ap26.dbx");assert!(latest_catalog("/source/gis/Shapefiles/County/bp99ap26.dbx",now).is_err());}
 #[test]fn official_catalog_if_supplied(){if let Ok(path)=std::env::var("NWS_CATALOG_FIXTURE"){let body=fs::read_to_string(path).unwrap();for st in STATES.split_whitespace(){let rows=catalog(&body,st).unwrap();for c in rows{assert!(zones(st,&c).is_ok());}}}}
 #[test]fn refuse_existing_and_symlink(){
  let root=std::env::temp_dir().join(format!("alerts-setup-tests-{}",std::process::id()));
  fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
  let a=root.join("config");let v=json!({"fixture":true});assert!(save(&a,&v).is_ok());
  assert_eq!(fs::metadata(a.join("config.json")).unwrap().mode()&0o777,0o600);
  assert_eq!(save(&a,&json!({"fixture":false})).unwrap_err().kind(),io::ErrorKind::AlreadyExists);
  assert_eq!(serde_json::from_slice::<serde_json::Value>(&fs::read(a.join("config.json")).unwrap()).unwrap(),v);
  let b=root.join("symlink");std::os::unix::fs::symlink(&a,&b).unwrap();assert!(save(&b,&v).is_err());
  fs::remove_dir_all(root).unwrap();
 }
}
