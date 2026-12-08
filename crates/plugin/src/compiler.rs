use crate::LoadError;
use crate::manifest::{MAX_WASM_BYTES, Wasm};
use ring::rand::{SecureRandom, SystemRandom};
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use wasmtime::component::{Component, types::ComponentItem};
use wasmtime::{Config, Engine};

static COMPILATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const COMPILER_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_STDERR: usize = 4096;

#[derive(Clone, Debug)]
pub struct Compiler {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

pub(crate) fn engine_config() -> wasmtime::Result<Config> {
    let mut config = Config::new();
    config.epoch_interruption(true).wasm_component_model(true);
    // Wasmtime 51 enables asynchronous host calls via bindgen and the async Store APIs.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    config.target("x86_64-unknown-linux-gnu")?;
    Ok(config)
}

pub fn compile_worker(mut args: impl Iterator<Item = OsString>) -> i32 {
    let (Some(input), Some(output), None) = (args.next(), args.next(), args.next()) else {
        eprintln!("expected input wasm and output cwasm");
        return 2;
    };
    let result = worker(Path::new(&input), Path::new(&output));
    match result {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    }
}

fn worker(input: &Path, output: &Path) -> Result<(), &'static str> {
    #[cfg(target_os = "linux")]
    linux_limits().map_err(|_| "cannot set compiler resource limits")?;

    let mut wasm = Vec::new();
    File::open(input)
        .and_then(|file| file.take(MAX_WASM_BYTES + 1).read_to_end(&mut wasm))
        .map_err(|_| "cannot read wasm input")?;
    if wasm.len() as u64 > MAX_WASM_BYTES {
        return Err("wasm input exceeds its size limit");
    }

    let engine = Engine::new(&engine_config().map_err(|_| "invalid engine configuration")?)
        .map_err(|_| "cannot create compiler engine")?;
    let component = Component::new(&engine, &wasm).map_err(|_| "invalid Wasm component")?;
    let ty = component.component_type();
    if ty.imports(&engine).any(|(name, item)| {
        !matches!(item.ty, ComponentItem::ComponentInstance(_))
            || !matches!(
                interface(name),
                Some(
                    "types"
                        | "host-http"
                        | "host-html"
                        | "host-crypto"
                        | "host-encoding"
                        | "host-env"
                        | "host-storage"
                        | "host-secrets"
                )
            )
    }) {
        return Err("component imports an unsupported interface");
    }
    if !ty.exports(&engine).any(|(name, item)| {
        interface(name) == Some("source") && matches!(item.ty, ComponentItem::ComponentInstance(_))
    }) {
        return Err("component does not export the source interface");
    }

    let bytes = component
        .serialize()
        .map_err(|_| "cannot serialize component")?;
    fs::write(output, bytes).map_err(|_| "cannot write compiled component")
}

fn interface(name: &str) -> Option<&str> {
    let (name, version) = name.strip_prefix("rr:source/")?.split_once("@0.1.")?;
    version.parse::<u64>().ok()?;
    Some(name)
}

#[cfg(target_os = "linux")]
fn linux_limits() -> io::Result<()> {
    for (resource, cap) in [(libc::RLIMIT_AS, 1 << 30), (libc::RLIMIT_CORE, 0)] {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // Both calls use initialized storage for the named process limit.
        if unsafe { libc::getrlimit(resource, &mut limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
        limit.rlim_cur = limit.rlim_cur.min(cap);
        limit.rlim_max = limit.rlim_max.min(cap);
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub(crate) async fn verified_wasm(path: &Path, expected: &Wasm) -> Result<Vec<u8>, LoadError> {
    if expected.size > MAX_WASM_BYTES {
        return Err(LoadError::Integrity(
            "wasm input exceeds its size limit".into(),
        ));
    }
    let mut wasm = Vec::new();
    tokio::fs::File::open(path)
        .await
        .map_err(|_| LoadError::Integrity("cannot read wasm input".into()))?
        .take(expected.size + 1)
        .read_to_end(&mut wasm)
        .await
        .map_err(|_| LoadError::Integrity("cannot read wasm input".into()))?;
    expected
        .verify(&wasm)
        .map_err(|error| LoadError::Integrity(error.into()))?;
    Ok(wasm)
}

impl Compiler {
    pub(crate) async fn load_component(
        self,
        engine: Engine,
        dir: PathBuf,
        hash: String,
        wasm: Vec<u8>,
    ) -> Result<Component, LoadError> {
        // The job owns the lock and temporary files until the child is reaped, even if
        // the caller drops the load future.
        tokio::spawn(async move {
            let _permit = COMPILATION.lock().await;
            check_dir(&dir)?;
            let mut compatibility = DefaultHasher::new();
            engine
                .precompile_compatibility_hash()
                .hash(&mut compatibility);
            let stem = format!("{hash}-{:016x}", compatibility.finish());
            let cache = dir.join(format!("{stem}.cwasm"));
            if let Ok(component) = open_compiled(&engine, &cache) {
                return Ok(component);
            }

            let mut nonce = [0; 16];
            SystemRandom::new().fill(&mut nonce).map_err(|_| {
                LoadError::Internal("cannot allocate a temporary compiler filename".into())
            })?;
            let stem = format!("{stem}.{}", hex::encode(nonce));
            let (input, mut file) = TempFile::create(dir.join(format!("{stem}.wasm.tmp")))?;
            io::Write::write_all(&mut file, &wasm).map_err(cache_error)?;
            drop(file);
            drop(wasm);
            let (output, file) = TempFile::create(dir.join(format!("{stem}.cwasm.tmp")))?;
            drop(file);

            self.run(&input.0, &output.0).await?;
            let component = open_compiled(&engine, &output.0)?;
            fs::rename(&output.0, cache).map_err(cache_error)?;
            Ok(component)
        })
        .await
        .map_err(|_| LoadError::Internal("compiler task ended unexpectedly".into()))?
    }

    async fn run(&self, input: &Path, output: &Path) -> Result<(), LoadError> {
        let mut command = tokio::process::Command::new(&self.program);
        command
            .args(&self.args)
            .arg(input)
            .arg(output)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        // The pre-exec routine only calls the process limit syscalls.
        unsafe {
            command.pre_exec(linux_limits);
        }
        let mut child = command.spawn().map_err(|error| {
            LoadError::Compile(format!("cannot start worker ({})", error.kind()))
        })?;
        let stderr = child.stderr.take();
        let result = tokio::time::timeout(COMPILER_TIMEOUT, async {
            tokio::try_join!(child.wait(), capture_stderr(stderr))
        })
        .await;
        match result {
            Ok(Ok((status, _))) if status.success() => Ok(()),
            Ok(Ok((status, stderr))) => Err(LoadError::Compile(format!(
                "{status}: {}",
                String::from_utf8_lossy(&stderr).trim()
            ))),
            Ok(Err(_)) => {
                let _ = child.kill().await;
                Err(LoadError::Compile("cannot collect worker status".into()))
            }
            Err(_) => {
                let _ = child.kill().await;
                Err(LoadError::CompileTimeout)
            }
        }
    }
}

async fn capture_stderr(mut stderr: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut captured = Vec::new();
    if let Some(stderr) = &mut stderr {
        stderr
            .take(MAX_STDERR as u64)
            .read_to_end(&mut captured)
            .await?;
        tokio::io::copy(stderr, &mut tokio::io::sink()).await?;
    }
    Ok(captured)
}

pub(crate) async fn prune(dir: &Path, keep: &[String]) -> Result<(), LoadError> {
    let _permit = COMPILATION.lock().await;
    let mut entries = match fs::symlink_metadata(dir) {
        Ok(_) => {
            check_dir(dir)?;
            fs::read_dir(dir).map_err(cache_error)?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(cache_error(error)),
    };
    entries.try_for_each(|entry| {
        let entry = entry.map_err(cache_error)?;
        let name = entry.file_name();
        let Some((hash, tail)) = name.to_str().and_then(|name| name.split_once('-')) else {
            return Ok(());
        };
        let Some((compatibility, suffix)) = tail.split_once('.') else {
            return Ok(());
        };
        if !lower_hex(hash, 64) || !lower_hex(compatibility, 16) {
            return Ok(());
        }
        let temporary = suffix == "cwasm.tmp"
            || suffix.split_once('.').is_some_and(|(nonce, rest)| {
                lower_hex(nonce, 32) && matches!(rest, "wasm.tmp" | "cwasm.tmp")
            });
        if (temporary || (suffix == "cwasm" && !keep.iter().any(|value| value == hash)))
            && !entry.file_type().map_err(cache_error)?.is_dir()
        {
            fs::remove_file(entry.path()).map_err(cache_error)?;
        }
        Ok(())
    })
}

fn lower_hex(raw: &str, size: usize) -> bool {
    raw.len() == size
        && raw
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn cache_error(error: io::Error) -> LoadError {
    LoadError::Internal(format!("compiler cache I/O failed ({})", error.kind()))
}

fn check_dir(dir: &Path) -> Result<(), LoadError> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if !dir.exists() {
        builder.create(dir).map_err(cache_error)?;
    }
    let meta = fs::symlink_metadata(dir).map_err(cache_error)?;
    if !meta.is_dir() || !trusted_owner(&meta) {
        return Err(LoadError::Internal(
            "compiler cache directory is not private".into(),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn trusted_owner(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // geteuid takes no pointers and returns the effective POSIX file owner.
    meta.uid() == unsafe { geteuid() } && meta.mode() & 0o022 == 0
}

#[cfg(not(unix))]
fn trusted_owner(_meta: &fs::Metadata) -> bool {
    false
}

fn open_compiled(engine: &Engine, path: &Path) -> Result<Component, LoadError> {
    let meta = fs::symlink_metadata(path).map_err(cache_error)?;
    if !meta.is_file() || !trusted_owner(&meta) {
        return Err(LoadError::Compile("untrusted compiled file".into()));
    }
    // Only the compiler writes these files in the owner-controlled cache.
    // Writers use new files and atomic rename, never modify mapped code in place.
    unsafe { Component::deserialize_file(engine, path) }
        .map_err(|_| LoadError::Compile("cannot deserialize compiled component".into()))
}

struct TempFile(PathBuf);

impl TempFile {
    fn create(path: PathBuf) -> Result<(Self, File), LoadError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(cache_error)?;
        Ok((Self(path), file))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
