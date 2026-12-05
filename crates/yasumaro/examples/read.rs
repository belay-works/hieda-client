//! ライブラリの使い方の例: `cargo run -p yasumaro --example read -- page.jpg`
//! (キーは YASUMARO_API_KEY、接続先は YASUMARO_BASE_URL)

use yasumaro::batch::{ReadOptions, read_one};
use yasumaro::cache::Cache;
use yasumaro::config::Config;
use yasumaro::output::{Format, render};
use yasumaro::{Client, OcrOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("画像のパスを渡す")?;
    let cfg = Config::load()?;
    let client = Client::new(&cfg.base_url, cfg.api_key()?);
    let opts = ReadOptions {
        ocr: OcrOptions {
            layout: false,
            retain: Some(false),
        },
        cache: Cache::default_dir().map(Cache::new),
        ..Default::default()
    };
    let r = read_one(&client, path.as_ref(), &opts)?;
    print!("{}", render(Format::Lines, &r.body, &path));
    eprintln!("クレジット {:?}・キャッシュから {}", r.credits, r.cached);
    Ok(())
}
