use komga_legado::corpus::{check_corpus_dir, parse_since_date, CorpusOptions};
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let directory = args.next().map(PathBuf::from).ok_or_else(|| {
        anyhow::anyhow!("用法：corpus_check <目录> [--since YYYY-MM-DD] [--json 输出文件]")
    })?;
    let mut options = CorpusOptions::default();
    let mut output = None;
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--since") => {
                let date = args
                    .next()
                    .and_then(|val| val.into_string().ok())
                    .ok_or_else(|| anyhow::anyhow!("--since 需要日期"))?;
                options.since_ms = Some(parse_since_date(&date)?);
            }
            Some("--json") => {
                output = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| anyhow::anyhow!("--json 需要文件路径"))?,
                ))
            }
            _ => anyhow::bail!("无法识别的参数 {flag:?}"),
        }
    }
    let report = check_corpus_dir(&directory, &options)?;
    let json = serde_json::to_string_pretty(&report)?;
    if let Some(path) = output {
        std::fs::write(path, &json)?;
    }
    println!("{json}");
    Ok(())
}
