mod weather;
fn wall()->f64 {std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(-1.,|t|t.as_secs_f64())}
fn main()->std::io::Result<()>{weather::run()}
