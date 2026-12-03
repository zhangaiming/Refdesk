mod install;

use anyhow::{Context, Result, anyhow, bail, ensure};
use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui;
use ring::{digest, signature};
use semver::Version;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

pub(crate) use install::{INSTALL_ARGUMENT, run_installer};

const ORIGIN: &str = "https://refdesk-releases-1302963336.cos.ap-guangzhou.myqcloud.com";
const RELEASE_PUBLIC_KEY: &str = "7cf6c98af43c4cd6beabbcdf018a464395b44eddff2c0474af6876a551ac1a28";
const MANIFEST_LIMIT: u64 = 64 * 1024;
const PACKAGE_LIMIT: u64 = 512 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    Windows,
    Macos,
}

impl Platform {
    fn current() -> Result<Self> {
        if cfg!(all(windows, target_arch = "x86_64")) {
            Ok(Self::Windows)
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Ok(Self::Macos)
        } else {
            bail!("当前平台没有自动更新包")
        }
    }

    fn filename(self, version: &Version) -> String {
        let suffix = match self {
            Self::Windows => "windows-x64.exe",
            Self::Macos => "macos-arm64.zip",
        };
        format!("refdesk-{version}-{suffix}")
    }
}

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    version: String,
    windows_x64: Asset,
    macos_arm64: Asset,
}

#[derive(Deserialize)]
struct Asset {
    size: u64,
    sha256: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Release {
    pub version: Version,
    pub size: u64,
    sha256: [u8; 32],
    platform: Platform,
}

impl Release {
    fn object_key(&self) -> String {
        format!(
            "releases/v{}/{}/{}",
            self.version,
            hex::encode(self.sha256),
            self.platform.filename(&self.version)
        )
    }

    fn cache_path(&self, directory: &Path) -> PathBuf {
        directory
            .join(hex::encode(self.sha256))
            .join(self.platform.filename(&self.version))
    }
}

fn decode_hex<const N: usize>(input: &str) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    hex::decode_to_slice(input, &mut bytes)?;
    Ok(bytes)
}

fn verify_manifest(
    data: &[u8],
    public_key: &str,
    current: &Version,
    platform: Platform,
) -> Result<Option<Release>> {
    let envelope: Envelope = serde_json::from_slice(data).context("更新清单格式无效")?;
    let key = decode_hex::<32>(public_key).context("更新公钥无效")?;
    let signed = decode_hex::<64>(&envelope.signature).context("更新清单签名格式无效")?;
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(envelope.payload.as_bytes(), &signed)
        .map_err(|_| anyhow!("更新清单签名验证失败"))?;
    let manifest: Manifest = serde_json::from_str(&envelope.payload).context("更新清单内容无效")?;
    ensure!(manifest.schema == 1, "此版本无法读取更新清单");
    let version = Version::parse(&manifest.version).context("更新版本号无效")?;
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "更新清单必须指向稳定版本"
    );
    if !version.cmp_precedence(current).is_gt() {
        return Ok(None);
    }
    let asset = match platform {
        Platform::Windows => manifest.windows_x64,
        Platform::Macos => manifest.macos_arm64,
    };
    ensure!((1..=PACKAGE_LIMIT).contains(&asset.size), "发布包大小无效");
    Ok(Some(Release {
        version,
        size: asset.size,
        sha256: decode_hex(&asset.sha256).context("发布包 SHA-256 无效")?,
        platform,
    }))
}

fn agent(connect: u64, total: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(connect)))
        .timeout_per_read(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(total)))
        .user_agent(concat!("Refdesk/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn check() -> Result<Option<Release>> {
    let platform = Platform::current()?;
    let key = update_public_key(option_env!("REFDESK_UPDATE_PUBLIC_KEY"));
    decode_hex::<32>(key).context("更新公钥无效")?;
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let mut response = agent(8, 15)
        .get(format!("{ORIGIN}/latest.json"))
        .header("Cache-Control", "no-cache")
        .call()
        .context("无法获取更新清单")?;
    ensure!(response.status().as_u16() == 200, "更新清单响应异常");
    let data = response
        .body_mut()
        .with_config()
        .limit(MANIFEST_LIMIT)
        .read_to_vec()
        .context("无法读取更新清单")?;
    verify_manifest(&data, key, &current, platform)
}

fn update_public_key(configured_key: Option<&str>) -> &str {
    configured_key
        .filter(|key| !key.is_empty())
        .unwrap_or(RELEASE_PUBLIC_KEY)
}

fn cache_dir() -> PathBuf {
    if std::env::var_os("REFDESK_CONFIG").is_some() {
        return crate::settings::config_path().with_file_name("updates");
    }
    dirs::cache_dir()
        .unwrap_or_else(|| crate::settings::config_path().with_file_name("cache"))
        .join("Refdesk")
        .join("updates")
}

fn hash_file(path: &Path) -> Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut writer = HashWriter(digest::Context::new(&digest::SHA256));
    io::copy(&mut file, &mut writer)?;
    Ok(writer.0.finish().as_ref().try_into()?)
}

struct HashWriter(digest::Context);

impl Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Release {
    fn validate_file(&self, path: &Path) -> Result<()> {
        ensure!(
            fs::metadata(path)?.len() == self.size && hash_file(path)? == self.sha256,
            "发布包的大小或 SHA-256 校验失败"
        );
        Ok(())
    }

    fn copy_verified(
        &self,
        mut input: impl Read,
        mut output: impl Write,
        mut progress: impl FnMut(u64),
    ) -> Result<()> {
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut total = 0;
        let mut buffer = [0; 64 * 1024];
        loop {
            let read = input.read(&mut buffer).context("读取发布包数据失败")?;
            if read == 0 {
                break;
            }
            total += read as u64;
            ensure!(total <= self.size, "发布包超过清单标注的大小");
            hash.update(&buffer[..read]);
            output
                .write_all(&buffer[..read])
                .context("写入发布包失败")?;
            progress(total);
        }
        ensure!(
            total == self.size && hash.finish().as_ref() == self.sha256,
            "发布包的大小或 SHA-256 校验失败"
        );
        Ok(())
    }

    fn store_package(
        &self,
        directory: &Path,
        fetch: impl FnOnce(&mut File) -> Result<()>,
    ) -> Result<PathBuf> {
        let path = self.cache_path(directory);
        if self.validate_file(&path).is_ok() {
            return Ok(path);
        }
        let parent = path.parent().context("发布包缓存目录无效")?;
        fs::create_dir_all(parent).context("无法创建更新缓存目录")?;
        let mut file = tempfile::NamedTempFile::new_in(parent).context("无法创建临时下载文件")?;
        fetch(file.as_file_mut())?;
        file.as_file().sync_all()?;
        // Another instance may have filled the same content-addressed cache entry.
        if let Err(error) = file.persist(&path)
            && self.validate_file(&path).is_err()
        {
            return Err(error).context("无法保存已验证的发布包");
        }
        Ok(path)
    }

    fn download(&self, progress: impl FnMut(u64)) -> Result<PathBuf> {
        self.store_package(&cache_dir(), |output| {
            let mut response = agent(10, 15 * 60)
                .get(format!("{ORIGIN}/{}", self.object_key()))
                .call()
                .context("无法下载发布包")?;
            ensure!(response.status().as_u16() == 200, "发布包响应异常");
            self.copy_verified(
                response
                    .body_mut()
                    .with_config()
                    .limit(self.size + 1)
                    .reader(),
                output,
                progress,
            )
        })
    }
}

pub(crate) enum Phase {
    Idle,
    Checking {
        manual: bool,
    },
    Available(Release),
    Downloading {
        release: Release,
        received: Arc<AtomicU64>,
    },
    Ready {
        release: Release,
        path: PathBuf,
    },
    Preparing(Version),
    UpToDate,
    Failed(String),
}

enum Event {
    Checked(Result<Option<Release>>),
    Downloaded(Release, Result<PathBuf>),
    Prepared(Result<install::InstallPlan>),
}

pub(crate) struct Updater {
    pub phase: Phase,
    sender: Sender<Event>,
    receiver: Receiver<Event>,
}

impl Updater {
    pub(crate) fn new() -> Self {
        let (sender, receiver) = unbounded();
        Self {
            phase: Phase::Idle,
            sender,
            receiver,
        }
    }

    pub(crate) fn visible(&self) -> bool {
        !matches!(self.phase, Phase::Idle | Phase::Checking { manual: false })
    }

    pub(crate) fn check(&mut self, ctx: &egui::Context, manual: bool) {
        if let Phase::Checking { manual: visible } = &mut self.phase {
            *visible |= manual;
        } else if matches!(self.phase, Phase::Idle) {
            self.phase = Phase::Checking { manual };
            self.work(ctx, || Event::Checked(check()));
        }
    }

    pub(crate) fn download(&mut self, ctx: &egui::Context, release: Release) {
        let received = Arc::new(AtomicU64::new(0));
        self.phase = Phase::Downloading {
            release: release.clone(),
            received: received.clone(),
        };
        let repaint = ctx.clone();
        self.work(ctx, move || {
            let mut last_repaint = std::time::Instant::now();
            let result = release.download(|bytes| {
                received.store(bytes, Ordering::Relaxed);
                if last_repaint.elapsed() >= Duration::from_millis(50) {
                    repaint.request_repaint();
                    last_repaint = std::time::Instant::now();
                }
            });
            Event::Downloaded(release, result)
        });
    }

    pub(crate) fn prepare(&mut self, ctx: &egui::Context, release: Release, path: PathBuf) {
        self.phase = Phase::Preparing(release.version.clone());
        self.work(ctx, move || {
            Event::Prepared(install::prepare(&release, &path))
        });
    }

    fn fail(&mut self, error: anyhow::Error) {
        self.phase = Phase::Failed(format!("{error:#}"));
    }

    fn work(&mut self, ctx: &egui::Context, job: impl FnOnce() -> Event + Send + 'static) {
        let ctx = ctx.clone();
        let sender = self.sender.clone();
        let spawn = std::thread::Builder::new()
            .name("refdesk-update".into())
            .spawn(move || {
                let _ = sender.send(job());
                ctx.request_repaint();
            });
        if let Err(error) = spawn {
            if !matches!(self.phase, Phase::Checking { manual: false }) {
                self.fail(anyhow!(error).context("无法启动更新任务"));
            } else {
                self.phase = Phase::Idle;
            }
        }
    }

    pub(crate) fn poll(&mut self, skipped_version: Option<&str>) -> Option<install::InstallPlan> {
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                Event::Checked(result) => {
                    let manual = matches!(self.phase, Phase::Checking { manual: true });
                    self.phase = match result {
                        Ok(Some(release))
                            if manual
                                || skipped_version.is_none_or(|skipped| {
                                    release.version.to_string() != skipped
                                }) =>
                        {
                            Phase::Available(release)
                        }
                        Ok(None) if manual => Phase::UpToDate,
                        Err(error) if manual => Phase::Failed(format!("{error:#}")),
                        _ => Phase::Idle,
                    };
                }
                Event::Downloaded(release, Ok(path)) => self.phase = Phase::Ready { release, path },
                Event::Downloaded(_, Err(error)) | Event::Prepared(Err(error)) => self.fail(error),
                Event::Prepared(Ok(plan)) => return Some(plan),
            }
        }
        None
    }

    pub(crate) fn launch(&mut self, plan: install::InstallPlan) -> bool {
        match plan.launch() {
            Ok(()) => true,
            Err(error) => {
                self.fail(error);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::{Value, json};

    #[test]
    fn update_key_defaults_to_release_key_and_accepts_an_override() {
        let default = update_public_key(None);
        assert_eq!(default, RELEASE_PUBLIC_KEY);
        assert!(decode_hex::<32>(default).is_ok());
        assert_eq!(update_public_key(Some("")), default);
        let (_, override_key) = signed_manifest("0.2.8", 10);
        assert_eq!(update_public_key(Some(&override_key)), override_key);
    }

    fn signed_manifest(version: &str, windows_size: u64) -> (Value, String) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let payload = json!({
            "schema": 1,
            "version": version,
            "windows_x64": {"size": windows_size, "sha256": "ab".repeat(32)},
            "macos_arm64": {"size": 30, "sha256": "cd".repeat(32)}
        })
        .to_string();
        let signature = key.sign(payload.as_bytes());
        let envelope = json!({"payload": payload, "signature": hex::encode(signature)});
        (envelope, hex::encode(key.public_key()))
    }

    #[test]
    fn signed_manifest_selects_new_stable_versions_and_platform_assets() {
        let current = Version::new(0, 2, 9);
        let (envelope, key) = signed_manifest("0.2.10", 20);
        let data = envelope.to_string();
        let windows = verify_manifest(data.as_bytes(), &key, &current, Platform::Windows)
            .unwrap()
            .unwrap();
        assert_eq!(windows.size, 20);
        assert_eq!(
            windows.object_key(),
            format!(
                "releases/v0.2.10/{}/refdesk-0.2.10-windows-x64.exe",
                "ab".repeat(32)
            )
        );
        let macos = verify_manifest(data.as_bytes(), &key, &current, Platform::Macos)
            .unwrap()
            .unwrap();
        assert_eq!(macos.size, 30);
        assert!(
            macos
                .object_key()
                .ends_with("/refdesk-0.2.10-macos-arm64.zip")
        );
        let newer = Version::new(0, 2, 11);
        for installed in [&windows.version, &newer] {
            assert!(
                verify_manifest(data.as_bytes(), &key, installed, Platform::Windows)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn manifest_rejects_wrong_signature_prerelease_and_oversized_package() {
        let current = Version::new(0, 2, 7);
        let (mut envelope, key) = signed_manifest("0.2.8", 10);
        envelope["signature"] = json!("00".repeat(64));
        assert!(
            verify_manifest(
                envelope.to_string().as_bytes(),
                &key,
                &current,
                Platform::Windows
            )
            .unwrap_err()
            .to_string()
            .contains("签名验证失败")
        );
        for (version, size) in [("0.2.8-rc.1", 10), ("0.2.8", PACKAGE_LIMIT + 1)] {
            let (envelope, key) = signed_manifest(version, size);
            assert!(
                verify_manifest(
                    envelope.to_string().as_bytes(),
                    &key,
                    &current,
                    Platform::Windows
                )
                .is_err()
            );
        }
    }

    #[test]
    fn skips_only_the_exact_version_during_startup_checks() {
        let current = Version::new(0, 2, 7);
        let mut updater = Updater::new();
        for (found, manual, expected) in [
            ("0.2.8", false, false),
            ("0.2.8", true, true),
            ("0.2.9", false, true),
        ] {
            let (envelope, key) = signed_manifest(found, 10);
            let result = verify_manifest(
                envelope.to_string().as_bytes(),
                &key,
                &current,
                Platform::Windows,
            );
            updater.phase = Phase::Checking { manual };
            updater.sender.send(Event::Checked(result)).unwrap();
            updater.poll(Some("0.2.8"));
            assert_eq!(matches!(updater.phase, Phase::Available(_)), expected);
        }
    }

    #[test]
    fn reuses_verified_cache_and_replaces_corruption_only_with_complete_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = vec![13_u8; 70_000];
        let release = Release {
            version: Version::new(0, 2, 8),
            size: bytes.len() as u64,
            sha256: digest::digest(&digest::SHA256, &bytes)
                .as_ref()
                .try_into()
                .unwrap(),
            platform: Platform::Windows,
        };
        let mut progress = Vec::new();
        let download = |file: &mut File| {
            release.copy_verified(bytes.as_slice(), file, |received| progress.push(received))
        };
        let path = release.store_package(dir.path(), download).unwrap();
        assert_eq!(progress, [65_536, 70_000]);
        let cached =
            release.store_package(dir.path(), |_| panic!("cache hit should avoid a fetch"));
        assert_eq!(cached.unwrap(), path);

        fs::write(&path, vec![42; bytes.len()]).unwrap();
        let truncated = release.store_package(dir.path(), |file| {
            release.copy_verified(&bytes[..100], file, |_| {})
        });
        assert!(truncated.is_err());
        assert!(release.validate_file(&path).is_err());
        assert_eq!(path.parent().unwrap().read_dir().unwrap().count(), 1);

        let repaired = release
            .store_package(dir.path(), |file| {
                release.copy_verified(bytes.as_slice(), file, |_| {})
            })
            .unwrap();
        assert_eq!(repaired, path);
        assert_eq!(fs::read(repaired).unwrap(), bytes);
    }
}
