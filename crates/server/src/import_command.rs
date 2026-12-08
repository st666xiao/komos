use anyhow::{Context, Result, bail, ensure};
use komga_core::AppConfig;
use komga_importer::ImportOptions;
use std::path::PathBuf;

pub(crate) async fn run(args: &[String]) -> Result<()> {
    let mut source = None;
    let mut target = None;
    let mut path_rewrite = None;
    let mut owner_id = None;
    let mut data_dir = None;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        if flag == "--help" {
            println!(
                "Usage: komga-server import-komga --source <offline.sqlite> --target <new.sqlite> [--path-rewrite /old/root=/new/root] [--owner-user-id ID] [--data-dir DIR]"
            );
            return Ok(());
        }
        let value = args
            .next()
            .with_context(|| format!("missing value after {flag}"))?;
        match flag.as_str() {
            "--source" if source.is_none() => source = Some(PathBuf::from(value)),
            "--target" if target.is_none() => target = Some(PathBuf::from(value)),
            "--data-dir" if data_dir.is_none() => data_dir = Some(PathBuf::from(value)),
            "--owner-user-id" if owner_id.is_none() => owner_id = Some(value.to_owned()),
            "--path-rewrite" if path_rewrite.is_none() => {
                let (from, to) = value
                    .split_once('=')
                    .context("use --path-rewrite /old=/new")?;
                ensure!(
                    !from.is_empty() && !to.is_empty(),
                    "path rewrite paths must be nonempty"
                );
                path_rewrite = Some((PathBuf::from(from), PathBuf::from(to)));
            }
            _ => bail!("unknown or repeated import argument {flag}"),
        }
    }
    let report = komga_importer::import(ImportOptions {
        source: source.context("--source offline SQLite snapshot is required")?,
        target: target.context("--target separate destination file is required")?,
        data_dir: match data_dir {
            Some(dir) => dir,
            None => AppConfig::load(None)?.storage.data_dir,
        },
        path_rewrite,
        owner_id,
    })
    .await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
