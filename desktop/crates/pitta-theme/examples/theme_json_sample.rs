//! 生成 nsh 主题文件样例（cargo run -p pitta-theme --example theme_json_sample）。
//!
//! 默认输出到 stdout；传 `--out <path>` 时写入文件。
//! 可选参数 `--seed <#rrggbb>` 指定强调色 seed，`--font <family>` 指定界面字体。

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut seed: Option<String> = None;
    let mut font: Option<String> = None;
    let mut out: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--seed" => {
                seed = args.get(i + 1).cloned();
                i += 2;
            }
            "--font" => {
                font = args.get(i + 1).cloned();
                i += 2;
            }
            "--out" => {
                out = args.get(i + 1).cloned();
                i += 2;
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }
    let seed = pitta_theme::resolve_seed(seed.as_deref());
    let json = pitta_theme::nsh::theme_json(&seed, font.as_deref());
    match out {
        Some(path) => {
            std::fs::write(&path, &json).expect("写入 theme.json 失败");
            eprintln!("已写入 {path}");
        }
        None => println!("{json}"),
    }
}
