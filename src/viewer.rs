//! File publisher and read-only loopback HTTP server for the local viewer.
//!
//! The publisher owns one dedicated per-session directory. Each successful
//! publication copies completed local files to fresh immutable relative asset
//! URLs and atomically replaces `manifest.json`. Every publish reads the
//! manifest from disk, and the server reads disk on every request, so separate
//! CLI invocations and a running server share no in-memory manifest state.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

const MANIFEST_FILE: &str = "manifest.json";
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_TARGET_BYTES: usize = 2048;
const NO_CACHE: &str = "no-store, no-cache, must-revalidate";
const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    InvalidInput(String),
    StaleUpdate {
        sequence: u64,
        current_sequence: u64,
    },
    SequenceConflict {
        sequence: u64,
        head: String,
        current_head: String,
    },
    CorruptManifest(String),
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(message) | Self::CorruptManifest(message) | Self::Io(message) => {
                f.write_str(message)
            }
            Self::StaleUpdate {
                sequence,
                current_sequence,
            } => write!(
                f,
                "stale viewer update: sequence {sequence} is older than current sequence {current_sequence}"
            ),
            Self::SequenceConflict {
                sequence,
                head,
                current_head,
            } => write!(
                f,
                "viewer update conflict at sequence {sequence}: head '{head}' does not match current head '{current_head}'"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// Comparison image URLs and overlay opacity stored in the manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub left: String,
    pub right: String,
    pub overlay: String,
    pub difference: String,
    pub opacity: f64,
}

/// Completed local comparison images to copy into the viewer directory.
#[derive(Debug, Clone)]
pub struct ComparisonFiles {
    pub left: PathBuf,
    pub right: PathBuf,
    pub overlay: PathBuf,
    pub difference: PathBuf,
    pub opacity: f64,
}

/// Publication state stored atomically in `manifest.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub scene: String,
    pub sequence: u64,
    pub head: String,
    pub displayed: String,
    pub glb: String,
    pub error: Option<String>,
    pub comparison: Option<Comparison>,
}

impl Manifest {
    fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("scene".to_string(), json!(self.scene));
        object.insert("sequence".to_string(), json!(self.sequence));
        object.insert("head".to_string(), json!(self.head));
        object.insert("displayed".to_string(), json!(self.displayed));
        object.insert("glb".to_string(), json!(self.glb));
        if let Some(error) = &self.error {
            object.insert("error".to_string(), json!(error));
        }
        if let Some(comparison) = &self.comparison {
            let mut value = Map::new();
            value.insert("left".to_string(), json!(comparison.left));
            value.insert("right".to_string(), json!(comparison.right));
            value.insert("overlay".to_string(), json!(comparison.overlay));
            value.insert("difference".to_string(), json!(comparison.difference));
            value.insert("opacity".to_string(), json!(comparison.opacity));
            object.insert("comparison".to_string(), Value::Object(value));
        }
        Value::Object(object)
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "manifest must be a JSON object".to_string())?;
        let scene = required_string(object, "scene")?;
        if scene.is_empty() {
            return Err("field 'scene' must not be empty".to_string());
        }
        let sequence = object
            .get("sequence")
            .and_then(Value::as_u64)
            .ok_or_else(|| "field 'sequence' must be an unsigned integer".to_string())?;
        let head = required_string(object, "head")?;
        if head.is_empty() {
            return Err("field 'head' must not be empty".to_string());
        }
        let displayed = required_string(object, "displayed")?;
        let glb = required_string(object, "glb")?;
        if !glb.is_empty() && !is_safe_relative_url(glb) {
            return Err("field 'glb' must be an empty or safe relative URL".to_string());
        }
        let error = match object.get("error") {
            None | Some(Value::Null) => None,
            Some(Value::String(error)) => Some(error.clone()),
            Some(_) => return Err("field 'error' must be a string when present".to_string()),
        };
        let comparison = match object.get("comparison") {
            None | Some(Value::Null) => None,
            Some(value) => Some(Comparison::from_json(value)?),
        };
        Ok(Self {
            scene: scene.to_string(),
            sequence,
            head: head.to_string(),
            displayed: displayed.to_string(),
            glb: glb.to_string(),
            error,
            comparison,
        })
    }
}

impl Comparison {
    fn from_json(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "field 'comparison' must be an object".to_string())?;
        let mut urls = Vec::with_capacity(4);
        for key in ["left", "right", "overlay", "difference"] {
            let url = required_string(object, key)?;
            if !is_safe_relative_url(url) {
                return Err(format!(
                    "comparison field '{key}' must be a safe relative URL"
                ));
            }
            urls.push(url.to_string());
        }
        let opacity = object
            .get("opacity")
            .and_then(Value::as_f64)
            .ok_or_else(|| "comparison field 'opacity' must be a number".to_string())?;
        if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
            return Err("comparison field 'opacity' must be between 0 and 1".to_string());
        }
        Ok(Self {
            left: urls.remove(0),
            right: urls.remove(0),
            overlay: urls.remove(0),
            difference: urls.remove(0),
            opacity,
        })
    }
}

fn required_string<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("field '{key}' must be a string"))
}

/// Publishes completed scene frames and comparisons into one viewer directory.
///
/// The caller holds the session writer lock across each method. The publisher
/// keeps no cached manifest state: every call reads `manifest.json` from disk.
#[derive(Debug, Clone)]
pub struct Publisher {
    dir: PathBuf,
    scene: String,
    publish_guard: Arc<Mutex<()>>,
}

impl Publisher {
    pub fn open(dir: impl AsRef<Path>, scene: impl Into<String>) -> Result<Self, Error> {
        let dir = dir.as_ref().to_path_buf();
        let scene = scene.into();
        if scene.is_empty() {
            return Err(Error::InvalidInput(
                "viewer scene must not be empty".to_string(),
            ));
        }
        fs::create_dir_all(&dir).map_err(|err| {
            io_error(format!(
                "Could not create viewer directory {}: {err}",
                dir.display()
            ))
        })?;
        if let Some(manifest) = read_manifest(&dir)? {
            if manifest.scene != scene {
                return Err(Error::InvalidInput(format!(
                    "viewer directory {} belongs to scene '{}', not '{scene}'",
                    dir.display(),
                    manifest.scene
                )));
            }
        }
        Ok(Self {
            dir,
            scene,
            publish_guard: Arc::new(Mutex::new(())),
        })
    }

    /// Read the current manifest from disk, or `None` before the first publish.
    pub fn manifest(&self) -> Result<Option<Manifest>, Error> {
        load_scene_manifest(&self.dir, &self.scene)
    }

    /// Publish a successful scene frame and atomically point the manifest at it.
    pub fn publish_scene(
        &self,
        sequence: u64,
        head: &str,
        glb: &Path,
        comparison: Option<ComparisonFiles>,
    ) -> Result<Manifest, Error> {
        if head.is_empty() {
            return Err(Error::InvalidInput(
                "head revision must not be empty".to_string(),
            ));
        }

        let _guard = lock_publish(&self.publish_guard);
        let current = load_scene_manifest(&self.dir, &self.scene)?;
        check_freshness(current.as_ref(), sequence, head)?;
        ensure_regular_file("GLB source", glb)?;
        if let Some(files) = &comparison {
            validate_comparison_files(files)?;
        }

        let mut created = CreatedAssets::default();
        let glb_url = publish_glb_copy(&self.dir, glb, &mut created)?;
        let new_comparison = match comparison {
            Some(files) => Some(publish_comparison_copy(&self.dir, &files, &mut created)?),
            None => None,
        };
        let preserved_comparison = if new_comparison.is_none() {
            current
                .as_ref()
                .filter(|manifest| manifest.displayed == head)
                .and_then(|manifest| manifest.comparison.clone())
        } else {
            None
        };
        let manifest = Manifest {
            scene: self.scene.clone(),
            sequence,
            head: head.to_string(),
            displayed: head.to_string(),
            glb: glb_url,
            error: None,
            comparison: new_comparison.or(preserved_comparison),
        };
        write_manifest_atomic(&self.dir, &manifest)?;
        created.commit();
        Ok(manifest)
    }

    /// Attach a comparison to the currently displayed revision without changing it.
    pub fn publish_comparison(
        &self,
        sequence: u64,
        revision: &str,
        comparison: ComparisonFiles,
    ) -> Result<Manifest, Error> {
        if revision.is_empty() {
            return Err(Error::InvalidInput(
                "revision must not be empty".to_string(),
            ));
        }

        let _guard = lock_publish(&self.publish_guard);
        let current = load_scene_manifest(&self.dir, &self.scene)?.ok_or_else(|| {
            Error::InvalidInput(
                "cannot publish a comparison before any scene frame exists".to_string(),
            )
        })?;
        if sequence < current.sequence {
            return Err(Error::StaleUpdate {
                sequence,
                current_sequence: current.sequence,
            });
        }
        if sequence > current.sequence {
            return Err(Error::InvalidInput(format!(
                "comparison sequence {sequence} must equal current viewer sequence {}",
                current.sequence
            )));
        }
        if revision != current.head {
            return Err(Error::SequenceConflict {
                sequence,
                head: revision.to_string(),
                current_head: current.head.clone(),
            });
        }
        if current.head != current.displayed || current.error.is_some() {
            return Err(Error::InvalidInput(format!(
                "cannot publish a comparison while displayed revision '{}' is stale (head '{}')",
                current.displayed, current.head
            )));
        }
        validate_comparison_files(&comparison)?;

        let mut created = CreatedAssets::default();
        let comparison_state = publish_comparison_copy(&self.dir, &comparison, &mut created)?;
        let mut manifest = current;
        manifest.comparison = Some(comparison_state);
        write_manifest_atomic(&self.dir, &manifest)?;
        created.commit();
        Ok(manifest)
    }

    /// Deliberately clear the displayed frame for an empty scene.
    pub fn publish_empty(&self, sequence: u64, head: &str) -> Result<Manifest, Error> {
        if head.is_empty() {
            return Err(Error::InvalidInput(
                "head revision must not be empty".to_string(),
            ));
        }

        let _guard = lock_publish(&self.publish_guard);
        let current = load_scene_manifest(&self.dir, &self.scene)?;
        check_freshness(current.as_ref(), sequence, head)?;
        let manifest = Manifest {
            scene: self.scene.clone(),
            sequence,
            head: head.to_string(),
            displayed: String::new(),
            glb: String::new(),
            error: None,
            comparison: None,
        };
        write_manifest_atomic(&self.dir, &manifest)?;
        Ok(manifest)
    }

    /// Record a failed update while preserving the last good displayed frame.
    pub fn publish_failure(
        &self,
        sequence: u64,
        head: &str,
        error: &str,
    ) -> Result<Manifest, Error> {
        if head.is_empty() {
            return Err(Error::InvalidInput(
                "head revision must not be empty".to_string(),
            ));
        }

        let _guard = lock_publish(&self.publish_guard);
        let current = load_scene_manifest(&self.dir, &self.scene)?;
        check_freshness(current.as_ref(), sequence, head)?;
        let manifest = match current {
            Some(current) => Manifest {
                scene: self.scene.clone(),
                sequence,
                head: head.to_string(),
                displayed: current.displayed,
                glb: current.glb,
                error: Some(error.to_string()),
                comparison: current.comparison,
            },
            None => Manifest {
                scene: self.scene.clone(),
                sequence,
                head: head.to_string(),
                displayed: String::new(),
                glb: String::new(),
                error: Some(error.to_string()),
                comparison: None,
            },
        };
        write_manifest_atomic(&self.dir, &manifest)?;
        Ok(manifest)
    }
}

fn lock_publish(guard: &Mutex<()>) -> MutexGuard<'_, ()> {
    guard
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn check_freshness(current: Option<&Manifest>, sequence: u64, head: &str) -> Result<(), Error> {
    if let Some(current) = current {
        if sequence < current.sequence {
            return Err(Error::StaleUpdate {
                sequence,
                current_sequence: current.sequence,
            });
        }
        if sequence == current.sequence && head != current.head {
            return Err(Error::SequenceConflict {
                sequence,
                head: head.to_string(),
                current_head: current.head.clone(),
            });
        }
    }
    Ok(())
}

fn validate_comparison_files(files: &ComparisonFiles) -> Result<(), Error> {
    if !files.opacity.is_finite() || !(0.0..=1.0).contains(&files.opacity) {
        return Err(Error::InvalidInput(format!(
            "comparison opacity must be a finite number between 0 and 1; got {}",
            files.opacity
        )));
    }
    ensure_regular_file("comparison left image", &files.left)?;
    ensure_regular_file("comparison right image", &files.right)?;
    ensure_regular_file("comparison overlay image", &files.overlay)?;
    ensure_regular_file("comparison difference image", &files.difference)?;
    Ok(())
}

fn ensure_regular_file(label: &str, path: &Path) -> Result<(), Error> {
    let metadata = fs::metadata(path).map_err(|err| {
        Error::InvalidInput(format!(
            "{label} is not a readable file ({}): {err}",
            path.display()
        ))
    })?;
    if !metadata.is_file() {
        return Err(Error::InvalidInput(format!(
            "{label} is not a regular file: {}",
            path.display()
        )));
    }
    Ok(())
}

#[derive(Default)]
struct CreatedAssets {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    committed: bool,
}

impl CreatedAssets {
    fn add_file(&mut self, path: PathBuf) {
        self.files.push(path);
    }

    fn add_dir(&mut self, path: PathBuf) {
        self.dirs.push(path);
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for CreatedAssets {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for file in self.files.drain(..) {
            let _ = fs::remove_file(file);
        }
        for dir in self.dirs.drain(..) {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn unique_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}-{:x}", nanos, std::process::id(), counter)
}

fn path_absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(err) if err.kind() == io::ErrorKind::NotFound)
}

fn publish_glb_copy(
    dir: &Path,
    source: &Path,
    created: &mut CreatedAssets,
) -> Result<String, Error> {
    let glb_dir = dir.join("glb");
    fs::create_dir_all(&glb_dir)
        .map_err(|err| io_error(format!("Could not create {}: {err}", glb_dir.display())))?;
    let (token, final_path, staging_path) = loop {
        let token = unique_token();
        let final_path = glb_dir.join(format!("{token}.glb"));
        let staging_path = glb_dir.join(format!(".tmp-{token}"));
        if path_absent(&final_path) && path_absent(&staging_path) {
            break (token, final_path, staging_path);
        }
    };
    copy_file_staged(source, &staging_path, &final_path, "GLB")?;
    created.add_file(final_path);
    sync_dir_best_effort(&glb_dir);
    Ok(format!("glb/{token}.glb"))
}

fn copy_file_staged(
    source: &Path,
    staging: &Path,
    final_path: &Path,
    label: &str,
) -> Result<(), Error> {
    let mut input = File::open(source).map_err(|err| {
        io_error(format!(
            "Could not open {label} source {}: {err}",
            source.display()
        ))
    })?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(staging)
        .map_err(|err| io_error(format!("Could not create {}: {err}", staging.display())))?;
    let copy_result = (|| -> io::Result<()> {
        io::copy(&mut input, &mut output)?;
        output.sync_all()
    })();
    drop(output);
    if let Err(err) = copy_result {
        let _ = fs::remove_file(staging);
        return Err(io_error(format!(
            "Could not copy {label} from {}: {err}",
            source.display()
        )));
    }
    if let Err(err) = fs::rename(staging, final_path) {
        let _ = fs::remove_file(staging);
        return Err(io_error(format!(
            "Could not publish {label} at {}: {err}",
            final_path.display()
        )));
    }
    Ok(())
}

fn publish_comparison_copy(
    dir: &Path,
    files: &ComparisonFiles,
    created: &mut CreatedAssets,
) -> Result<Comparison, Error> {
    let comparisons_dir = dir.join("comparisons");
    fs::create_dir_all(&comparisons_dir).map_err(|err| {
        io_error(format!(
            "Could not create {}: {err}",
            comparisons_dir.display()
        ))
    })?;
    let (token, final_dir, staging_dir) = loop {
        let token = unique_token();
        let final_dir = comparisons_dir.join(&token);
        let staging_dir = comparisons_dir.join(format!(".tmp-{token}"));
        if path_absent(&final_dir) && path_absent(&staging_dir) {
            break (token, final_dir, staging_dir);
        }
    };
    fs::create_dir(&staging_dir).map_err(|err| {
        io_error(format!(
            "Could not create comparison staging directory {}: {err}",
            staging_dir.display()
        ))
    })?;

    let sources = [
        ("left.png", &files.left),
        ("right.png", &files.right),
        ("overlay.png", &files.overlay),
        ("difference.png", &files.difference),
    ];
    let copy_result = (|| -> Result<(), Error> {
        for (name, source) in sources {
            let mut input = File::open(source).map_err(|err| {
                io_error(format!(
                    "Could not open comparison image {}: {err}",
                    source.display()
                ))
            })?;
            let target = staging_dir.join(name);
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(|err| io_error(format!("Could not create {}: {err}", target.display())))?;
            let result = (|| -> io::Result<()> {
                io::copy(&mut input, &mut output)?;
                output.sync_all()
            })();
            drop(output);
            if let Err(err) = result {
                return Err(io_error(format!(
                    "Could not copy comparison image {}: {err}",
                    source.display()
                )));
            }
        }
        Ok(())
    })();
    if let Err(err) = copy_result {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }
    if let Err(err) = fs::rename(&staging_dir, &final_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(io_error(format!(
            "Could not publish comparison assets at {}: {err}",
            final_dir.display()
        )));
    }
    created.add_dir(final_dir);
    sync_dir_best_effort(&comparisons_dir);
    Ok(Comparison {
        left: format!("comparisons/{token}/left.png"),
        right: format!("comparisons/{token}/right.png"),
        overlay: format!("comparisons/{token}/overlay.png"),
        difference: format!("comparisons/{token}/difference.png"),
        opacity: files.opacity,
    })
}

fn write_manifest_atomic(dir: &Path, manifest: &Manifest) -> Result<(), Error> {
    let mut bytes = serde_json::to_vec(&manifest.to_json())
        .map_err(|err| io_error(format!("Could not encode viewer manifest: {err}")))?;
    bytes.push(b'\n');
    fs::create_dir_all(dir).map_err(|err| {
        io_error(format!(
            "Could not create viewer directory {}: {err}",
            dir.display()
        ))
    })?;
    let path = dir.join(MANIFEST_FILE);
    let temp = dir.join(format!(".manifest.tmp-{}", unique_token()));
    let write_result = (|| -> Result<(), Error> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|err| io_error(format!("Could not create {}: {err}", temp.display())))?;
        let result = (|| -> io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()
        })();
        drop(file);
        if let Err(err) = result {
            return Err(io_error(format!(
                "Could not write viewer manifest temp {}: {err}",
                temp.display()
            )));
        }
        fs::rename(&temp, &path).map_err(|err| {
            io_error(format!(
                "Could not replace viewer manifest {}: {err}",
                path.display()
            ))
        })
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    sync_dir_best_effort(dir);
    Ok(())
}

fn sync_dir_best_effort(dir: &Path) {
    if let Ok(file) = File::open(dir) {
        let _ = file.sync_all();
    }
}

fn read_manifest(dir: &Path) -> Result<Option<Manifest>, Error> {
    let path = dir.join(MANIFEST_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(io_error(format!(
                "Could not read viewer manifest {}: {err}",
                path.display()
            )))
        }
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|err| {
        Error::CorruptManifest(format!("{} is not valid JSON: {err}", path.display()))
    })?;
    Manifest::from_json(&value)
        .map(Some)
        .map_err(|message| Error::CorruptManifest(format!("{}: {message}", path.display())))
}

fn load_scene_manifest(dir: &Path, scene: &str) -> Result<Option<Manifest>, Error> {
    let Some(manifest) = read_manifest(dir)? else {
        return Ok(None);
    };
    if manifest.scene != scene {
        return Err(Error::InvalidInput(format!(
            "viewer directory {} belongs to scene '{}', not '{scene}'",
            dir.display(),
            manifest.scene
        )));
    }
    Ok(Some(manifest))
}

fn is_safe_relative_url(value: &str) -> bool {
    if value.is_empty() || value.len() > 256 {
        return false;
    }
    value.split('/').all(|segment| {
        !segment.is_empty()
            && segment.len() <= 64
            && segment
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_alphanumeric())
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    })
}

fn io_error(message: impl Into<String>) -> Error {
    Error::Io(message.into())
}

/// Read-only loopback HTTP server for one viewer directory and embedded page.
pub struct Server {
    listener: TcpListener,
    addr: SocketAddr,
    session_dir: PathBuf,
    html: Arc<Vec<u8>>,
}

impl Server {
    /// Bind `127.0.0.1:port` (`0` selects an ephemeral port).
    pub fn bind(
        port: u16,
        session_dir: impl AsRef<Path>,
        html: impl Into<Vec<u8>>,
    ) -> Result<Self, Error> {
        let listener =
            TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).map_err(|err| {
                io_error(format!(
                    "Could not bind viewer server on 127.0.0.1:{port}: {err}"
                ))
            })?;
        let addr = listener
            .local_addr()
            .map_err(|err| io_error(format!("Could not read viewer server address: {err}")))?;
        listener.set_nonblocking(true).map_err(|err| {
            io_error(format!("Could not configure viewer server listener: {err}"))
        })?;
        Ok(Self {
            listener,
            addr,
            session_dir: session_dir.as_ref().to_path_buf(),
            html: Arc::new(html.into()),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    /// Serve the page, uncached manifest and generated assets until stopped.
    pub fn serve(self) -> Result<(), Error> {
        self.serve_while(&AtomicBool::new(false))
    }

    fn serve_while(&self, stop: &AtomicBool) -> Result<(), Error> {
        while !stop.load(Ordering::Acquire) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let session_dir = self.session_dir.clone();
                    let html = Arc::clone(&self.html);
                    let _ = thread::Builder::new()
                        .name("bk-viewer-http".to_string())
                        .spawn(move || {
                            let _ = handle_connection(stream, &session_dir, html.as_slice());
                        });
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    return Err(io_error(format!("Viewer server accept loop failed: {err}")))
                }
            }
        }
        Ok(())
    }
}

enum Route {
    Page,
    Manifest,
    Asset {
        relative: String,
        content_type: &'static str,
    },
}

fn handle_connection(mut stream: TcpStream, root: &Path, html: &[u8]) -> io::Result<()> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut buffer = Vec::new();
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        if let Some(end) = find_header_end(&buffer) {
            if end > MAX_HEADER_BYTES {
                respond_error(&mut stream, "431 Request Header Fields Too Large", true)?;
                return Ok(());
            }
            break end;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            respond_error(&mut stream, "431 Request Header Fields Too Large", true)?;
            return Ok(());
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                respond_error(&mut stream, "400 Bad Request", true)?;
                return Ok(());
            }
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Ok(()),
        }
    };
    let head = &buffer[..header_end];
    let request_line_bytes = head.split(|byte| *byte == b'\n').next().unwrap_or(&[]);
    let request_line_bytes = request_line_bytes
        .strip_suffix(b"\r")
        .unwrap_or(request_line_bytes);
    let request_line = match std::str::from_utf8(request_line_bytes) {
        Ok(line) => line,
        Err(_) => {
            respond_error(&mut stream, "400 Bad Request", true)?;
            return Ok(());
        }
    };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        respond_error(&mut stream, "400 Bad Request", true)?;
        return Ok(());
    };
    if !version.starts_with("HTTP/1.") {
        respond_error(&mut stream, "400 Bad Request", true)?;
        return Ok(());
    }
    let is_get = method == "GET";
    let is_head = method == "HEAD";
    if !is_get && !is_head {
        respond_method_not_allowed(&mut stream)?;
        return Ok(());
    }
    let send_body = is_get;
    if !target.starts_with('/')
        || target.contains('#')
        || !target.is_ascii()
        || target.len() > MAX_TARGET_BYTES
    {
        respond_error(&mut stream, "400 Bad Request", send_body)?;
        return Ok(());
    }
    let path = target.split('?').next().unwrap_or(target);
    let Some(route) = resolve_route(path) else {
        respond_error(&mut stream, "404 Not Found", send_body)?;
        return Ok(());
    };

    match route {
        Route::Page => respond_bytes(
            &mut stream,
            send_body,
            "200 OK",
            Some("text/html; charset=utf-8"),
            NO_CACHE,
            &[],
            html,
        )?,
        Route::Manifest => {
            let manifest_path = root.join(MANIFEST_FILE);
            match fs::read(&manifest_path) {
                Ok(bytes) => respond_bytes(
                    &mut stream,
                    send_body,
                    "200 OK",
                    Some("application/json; charset=utf-8"),
                    NO_CACHE,
                    &[],
                    &bytes,
                )?,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    respond_error(&mut stream, "404 Not Found", send_body)?
                }
                Err(_) => respond_error(&mut stream, "500 Internal Server Error", send_body)?,
            }
        }
        Route::Asset {
            relative,
            content_type,
        } => {
            let root_canonical = match fs::canonicalize(root) {
                Ok(path) => path,
                Err(_) => {
                    respond_error(&mut stream, "404 Not Found", send_body)?;
                    return Ok(());
                }
            };
            let candidate = root.join(relative);
            let canonical = match fs::canonicalize(&candidate) {
                Ok(path) => path,
                Err(_) => {
                    respond_error(&mut stream, "404 Not Found", send_body)?;
                    return Ok(());
                }
            };
            if !canonical.starts_with(&root_canonical) {
                respond_error(&mut stream, "404 Not Found", send_body)?;
                return Ok(());
            }
            let metadata = match fs::metadata(&canonical) {
                Ok(metadata) if metadata.is_file() => metadata,
                _ => {
                    respond_error(&mut stream, "404 Not Found", send_body)?;
                    return Ok(());
                }
            };
            let mut file = match File::open(&canonical) {
                Ok(file) => file,
                Err(_) => {
                    respond_error(&mut stream, "404 Not Found", send_body)?;
                    return Ok(());
                }
            };
            write_http_headers(
                &mut stream,
                "200 OK",
                Some(content_type),
                IMMUTABLE_CACHE,
                &[],
                metadata.len(),
            )?;
            if is_get {
                io::copy(&mut file, &mut stream)?;
            }
            stream.flush()?;
        }
    }
    Ok(())
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    let crlf = buffer.windows(4).position(|window| window == b"\r\n\r\n");
    let lf = buffer.windows(2).position(|window| window == b"\n\n");
    match (crlf, lf) {
        (Some(crlf), Some(lf)) => Some(crlf.min(lf)),
        (Some(index), None) | (None, Some(index)) => Some(index),
        (None, None) => None,
    }
}

fn resolve_route(path: &str) -> Option<Route> {
    if path == "/" || path == "/index.html" {
        return Some(Route::Page);
    }
    if path == "/manifest.json" {
        return Some(Route::Manifest);
    }
    if let Some(rest) = path.strip_prefix("/glb/") {
        let token = rest.strip_suffix(".glb")?;
        if is_safe_token(token) {
            return Some(Route::Asset {
                relative: format!("glb/{token}.glb"),
                content_type: "model/gltf-binary",
            });
        }
        return None;
    }
    if let Some(rest) = path.strip_prefix("/comparisons/") {
        let (token, name) = rest.split_once('/')?;
        if is_safe_token(token)
            && matches!(
                name,
                "left.png" | "right.png" | "overlay.png" | "difference.png"
            )
        {
            return Some(Route::Asset {
                relative: format!("comparisons/{token}/{name}"),
                content_type: "image/png",
            });
        }
    }
    None
}

fn is_safe_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 64
        && token
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn respond_error(stream: &mut TcpStream, status: &str, include_body: bool) -> io::Result<()> {
    respond_bytes(
        stream,
        include_body,
        status,
        Some("text/plain; charset=utf-8"),
        NO_CACHE,
        &[],
        b"request failed\n",
    )
}

fn respond_method_not_allowed(stream: &mut TcpStream) -> io::Result<()> {
    respond_bytes(
        stream,
        true,
        "405 Method Not Allowed",
        Some("text/plain; charset=utf-8"),
        NO_CACHE,
        &[("Allow", "GET, HEAD")],
        b"method not allowed\n",
    )
}

fn respond_bytes(
    stream: &mut TcpStream,
    include_body: bool,
    status: &str,
    content_type: Option<&str>,
    cache_control: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<()> {
    write_http_headers(
        stream,
        status,
        content_type,
        cache_control,
        extra_headers,
        body.len() as u64,
    )?;
    if include_body {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn write_http_headers(
    stream: &mut TcpStream,
    status: &str,
    content_type: Option<&str>,
    cache_control: &str,
    extra_headers: &[(&str, &str)],
    content_length: u64,
) -> io::Result<()> {
    let mut head = String::with_capacity(256);
    head.push_str("HTTP/1.1 ");
    head.push_str(status);
    head.push_str("\r\n");
    if let Some(content_type) = content_type {
        head.push_str("Content-Type: ");
        head.push_str(content_type);
        head.push_str("\r\n");
    }
    head.push_str(&format!("Content-Length: {content_length}\r\n"));
    head.push_str("Cache-Control: ");
    head.push_str(cache_control);
    head.push_str("\r\n");
    if cache_control == NO_CACHE {
        head.push_str("Pragma: no-cache\r\nExpires: 0\r\n");
    }
    for (name, value) in extra_headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;
    use std::sync::atomic::AtomicU64;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "bk-viewer-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    fn comparison_sources(
        dir: &Path,
        prefix: &str,
        opacity: f64,
    ) -> (ComparisonFiles, Vec<Vec<u8>>) {
        fs::create_dir_all(dir).unwrap();
        let names = ["left", "right", "overlay", "difference"];
        let mut paths = Vec::new();
        let mut contents = Vec::new();
        for name in names {
            let path = dir.join(format!("{name}.png"));
            let bytes = format!("{prefix}|{name}").into_bytes();
            fs::write(&path, &bytes).unwrap();
            paths.push(path);
            contents.push(bytes);
        }
        let files = ComparisonFiles {
            left: paths[0].clone(),
            right: paths[1].clone(),
            overlay: paths[2].clone(),
            difference: paths[3].clone(),
            opacity,
        };
        (files, contents)
    }

    struct HttpResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl HttpResponse {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    fn parse_http_response(raw: &[u8]) -> HttpResponse {
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("response must contain a header terminator");
        let head = std::str::from_utf8(&raw[..split]).expect("response headers must be UTF-8");
        let mut lines = head.split("\r\n");
        let status_line = lines.next().expect("status line");
        let mut status_parts = status_line.split_whitespace();
        assert_eq!(status_parts.next(), Some("HTTP/1.1"));
        let status: u16 = status_parts
            .next()
            .expect("status code")
            .parse()
            .expect("numeric status code");
        let headers = lines
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                Some((name.trim().to_ascii_lowercase(), value.trim().to_string()))
            })
            .collect();
        HttpResponse {
            status,
            headers,
            body: raw[split + 4..].to_vec(),
        }
    }

    fn send_raw(addr: SocketAddr, raw: &[u8]) -> HttpResponse {
        let mut stream = TcpStream::connect(addr).expect("connect to viewer server");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let _ = stream.write_all(raw);
        let _ = stream.flush();
        let _ = stream.shutdown(Shutdown::Write);
        let mut response = Vec::new();
        stream
            .read_to_end(&mut response)
            .expect("read viewer response");
        assert!(!response.is_empty(), "server closed without a response");
        parse_http_response(&response)
    }

    fn request(addr: SocketAddr, method: &str, target: &str) -> HttpResponse {
        let raw =
            format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        send_raw(addr, raw.as_bytes())
    }

    fn get(addr: SocketAddr, target: &str) -> HttpResponse {
        let response = request(addr, "GET", target);
        let expected: usize = response
            .header("content-length")
            .unwrap_or_else(|| panic!("missing Content-Length for {target}"))
            .parse()
            .expect("numeric Content-Length");
        assert_eq!(response.body.len(), expected, "body length for {target}");
        response
    }

    fn manifest_json(addr: SocketAddr) -> Value {
        let response = get(addr, "/manifest.json");
        assert_eq!(response.status, 200);
        let cache = response.header("cache-control").unwrap_or("");
        assert!(cache.contains("no-store") && cache.contains("no-cache"));
        serde_json::from_slice(&response.body).expect("manifest JSON")
    }

    struct RunningServer {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<Result<(), Error>>>,
    }

    impl RunningServer {
        fn start(dir: &Path, html: &[u8]) -> Self {
            let server = Server::bind(0, dir, html.to_vec()).unwrap();
            let addr = server.local_addr();
            assert!(addr.ip().is_loopback());
            assert_ne!(addr.port(), 0);
            assert_eq!(server.origin(), format!("http://127.0.0.1:{}", addr.port()));
            let stop = Arc::new(AtomicBool::new(false));
            let thread_stop = Arc::clone(&stop);
            let handle = thread::spawn(move || server.serve_while(thread_stop.as_ref()));
            Self {
                addr,
                stop,
                handle: Some(handle),
            }
        }

        fn stop(mut self) {
            self.stop.store(true, Ordering::Release);
            let result = self
                .handle
                .take()
                .expect("server handle")
                .join()
                .expect("server thread");
            result.expect("server loop");
        }
    }

    impl Drop for RunningServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    #[test]
    fn serves_missing_state_page_manifest_and_generated_assets_only() {
        let temp = TempDir::new("http");
        let root = temp.path();
        let session_dir = root.join("viewer");
        let html = b"<!doctype html><html><body>viewer page</body></html>";
        let server = RunningServer::start(&session_dir, html);

        let page = get(server.addr, "/");
        assert_eq!(page.status, 200);
        assert_eq!(page.body, html);
        assert_eq!(
            page.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert!(page.header("cache-control").unwrap().contains("no-store"));
        let page_alias = get(server.addr, "/index.html");
        assert_eq!(page_alias.status, 200);
        assert_eq!(page_alias.body, html);

        let missing = get(server.addr, "/manifest.json");
        assert_eq!(missing.status, 404);
        let missing_cache = missing.header("cache-control").unwrap();
        assert!(missing_cache.contains("no-store"));
        assert!(missing_cache.contains("no-cache"));
        assert_eq!(missing.header("pragma"), Some("no-cache"));
        assert_eq!(get(server.addr, "/glb/missing.glb").status, 404);
        assert_eq!(get(server.addr, "/comparisons/token/left.png").status, 404);

        write_file(&root.join("secret.txt"), b"TOP-SECRET-USER-FILE");
        write_file(&root.join("head.json"), b"history-state");
        write_file(&session_dir.join("notes.txt"), b"NOT-PUBLISHED");
        let publisher = Publisher::open(&session_dir, "chair").unwrap();
        assert!(publisher.manifest().unwrap().is_none());
        assert_eq!(get(server.addr, "/manifest.json").status, 404);

        let glb_source = root.join("completed").join("chair.glb");
        let glb_bytes = b"GLB-CHAIR-ONE";
        write_file(&glb_source, glb_bytes);
        let manifest = publisher
            .publish_scene(1, "rev-000001", &glb_source, None)
            .unwrap();
        assert_eq!(manifest.scene, "chair");
        assert_eq!(manifest.sequence, 1);
        assert_eq!(manifest.head, "rev-000001");
        assert_eq!(manifest.displayed, "rev-000001");
        assert!(manifest.glb.starts_with("glb/"));
        assert!(manifest.glb.ends_with(".glb"));
        assert!(manifest.error.is_none());
        assert!(manifest.comparison.is_none());

        let manifest_response = get(server.addr, "/manifest.json");
        assert_eq!(manifest_response.status, 200);
        assert_eq!(
            manifest_response.header("content-type"),
            Some("application/json; charset=utf-8")
        );
        let cache = manifest_response.header("cache-control").unwrap();
        assert!(cache.contains("no-store"));
        assert!(cache.contains("no-cache"));
        assert_eq!(manifest_response.header("pragma"), Some("no-cache"));
        let value: Value = serde_json::from_slice(&manifest_response.body).unwrap();
        assert_eq!(value["scene"], "chair");
        assert_eq!(value["sequence"], 1);
        assert_eq!(value["head"], "rev-000001");
        assert_eq!(value["displayed"], "rev-000001");
        assert_eq!(value["glb"], manifest.glb.as_str());
        assert!(value.get("error").is_none());
        assert!(value.get("comparison").is_none());
        assert!(
            !String::from_utf8_lossy(&manifest_response.body).contains(&root.display().to_string())
        );

        let glb_response = get(server.addr, &format!("/{}", manifest.glb));
        assert_eq!(glb_response.status, 200);
        assert_eq!(glb_response.body, glb_bytes);
        assert_eq!(
            glb_response.header("content-type"),
            Some("model/gltf-binary")
        );
        assert_eq!(glb_response.header("cache-control"), Some(IMMUTABLE_CACHE));
        assert_eq!(
            get(server.addr, &format!("/{}?v=1", manifest.glb)).body,
            glb_bytes
        );

        let head_manifest = request(server.addr, "HEAD", "/manifest.json");
        assert_eq!(head_manifest.status, 200);
        assert!(head_manifest.body.is_empty());
        assert_eq!(
            head_manifest
                .header("content-length")
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            manifest_response.body.len()
        );
        let head_glb = request(server.addr, "HEAD", &format!("/{}", manifest.glb));
        assert_eq!(head_glb.status, 200);
        assert!(head_glb.body.is_empty());
        assert_eq!(
            head_glb
                .header("content-length")
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            glb_bytes.len()
        );

        for method in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"] {
            let response = request(server.addr, method, "/manifest.json");
            assert_eq!(response.status, 405, "method {method}");
            assert_eq!(response.header("allow"), Some("GET, HEAD"));
        }
        assert_eq!(
            manifest_json(server.addr)["sequence"].as_u64(),
            Some(1),
            "unsupported methods must not alter state"
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                root.join("secret.txt"),
                session_dir.join("glb").join("leak.glb"),
            )
            .unwrap();
        }
        write_file(
            &session_dir.join("glb").join(".tmp-hidden"),
            b"TEMP-PARTIAL",
        );
        write_file(&session_dir.join("glb").join("other.txt"), b"NOT-A-GLB");
        for target in [
            "/head.json",
            "/notes.txt",
            "/records/rev-000001.json",
            "/blends/rev-000001.blend",
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/glb/../secret.txt",
            "/glb/%2e%2e/secret.txt",
            "/glb/leak.glb",
            "/glb/.tmp-hidden",
            "/glb/other.txt",
            "/glb/a/b.glb",
            "/comparisons/token/..%2f..%2fsecret.txt",
            "/comparisons/token/left.png/extra",
            "/comparisons/token/left.png",
            "//etc/passwd",
        ] {
            let response = get(server.addr, target);
            assert!(
                response.status == 404 || response.status == 400,
                "target {target} returned {}",
                response.status
            );
            assert!(!String::from_utf8_lossy(&response.body).contains("TOP-SECRET"));
            assert!(!String::from_utf8_lossy(&response.body).contains("NOT-A-GLB"));
            assert!(!String::from_utf8_lossy(&response.body).contains("NOT-PUBLISHED"));
        }

        let bad = send_raw(server.addr, b"NOT-HTTP\r\n\r\n");
        assert_eq!(bad.status, 400);
        let absolute = send_raw(
            server.addr,
            b"GET http://127.0.0.1/manifest.json HTTP/1.1\r\n\r\n",
        );
        assert_eq!(absolute.status, 400);
        let too_big = format!(
            "GET / HTTP/1.1\r\nX-Pad: {}\r\n\r\n",
            "a".repeat(MAX_HEADER_BYTES + 16)
        );
        assert_eq!(send_raw(server.addr, too_big.as_bytes()).status, 431);

        server.stop();
    }

    #[test]
    fn publisher_enforces_sequence_failure_retry_rollback_and_comparisons() {
        let temp = TempDir::new("state");
        let root = temp.path();
        let session_dir = root.join("viewer");
        let sources = root.join("sources");
        let make_glb = |name: &str, bytes: &[u8]| {
            let path = sources.join(name);
            write_file(&path, bytes);
            path
        };
        let glb1 = make_glb("one.glb", b"GLB-ONE");
        let glb1_redo = make_glb("one-redo.glb", b"GLB-ONE-REDO");
        let glb1_retry = make_glb("one-retry.glb", b"GLB-ONE-RETRY");
        let glb2 = make_glb("two.glb", b"GLB-TWO");
        let glb3 = make_glb("three.glb", b"GLB-THREE");
        let glb4 = make_glb("four.glb", b"GLB-FOUR");

        let publisher = Publisher::open(&session_dir, "chair").unwrap();
        assert!(publisher.manifest().unwrap().is_none());

        let first_failure = publisher
            .publish_failure(1, "rev-000001", "render failed")
            .unwrap();
        assert_eq!(first_failure.scene, "chair");
        assert_eq!(first_failure.sequence, 1);
        assert_eq!(first_failure.head, "rev-000001");
        assert_eq!(first_failure.displayed, "");
        assert_eq!(first_failure.glb, "");
        assert_eq!(first_failure.error.as_deref(), Some("render failed"));
        assert!(first_failure.comparison.is_none());
        let disk_value: Value =
            serde_json::from_slice(&fs::read(session_dir.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(disk_value["displayed"], "");
        assert_eq!(disk_value["glb"], "");
        assert_eq!(disk_value["error"], "render failed");
        assert!(!session_dir.join("glb").exists());
        assert!(!session_dir.join("comparisons").exists());

        let first_success = publisher
            .publish_scene(1, "rev-000001", &glb1, None)
            .unwrap();
        assert_eq!(first_success.sequence, 1);
        assert_eq!(first_success.head, "rev-000001");
        assert_eq!(first_success.displayed, "rev-000001");
        assert!(first_success.error.is_none());
        assert!(first_success.glb.starts_with("glb/"));
        let glb1_url = first_success.glb.clone();
        assert_eq!(fs::read(session_dir.join(&glb1_url)).unwrap(), b"GLB-ONE");

        let failure_two = publisher
            .publish_failure(2, "rev-000002", "GLB export failed")
            .unwrap();
        assert_eq!(failure_two.sequence, 2);
        assert_eq!(failure_two.head, "rev-000002");
        assert_eq!(failure_two.displayed, "rev-000001");
        assert_eq!(failure_two.glb, glb1_url);
        assert_eq!(failure_two.error.as_deref(), Some("GLB export failed"));
        assert!(failure_two.comparison.is_none());
        assert_eq!(fs::read(session_dir.join(&glb1_url)).unwrap(), b"GLB-ONE");

        let success_two = publisher
            .publish_scene(2, "rev-000002", &glb2, None)
            .unwrap();
        assert_eq!(success_two.sequence, 2);
        assert_eq!(success_two.displayed, "rev-000002");
        assert!(success_two.error.is_none());
        assert_ne!(success_two.glb, glb1_url);
        let glb2_url = success_two.glb.clone();
        assert_eq!(fs::read(session_dir.join(&glb1_url)).unwrap(), b"GLB-ONE");
        assert_eq!(fs::read(session_dir.join(&glb2_url)).unwrap(), b"GLB-TWO");

        let (comp_a, comp_a_bytes) = comparison_sources(&sources.join("comparison-a"), "A", 0.35);
        let with_comp_a = publisher
            .publish_comparison(2, "rev-000002", comp_a)
            .unwrap();
        assert_eq!(with_comp_a.sequence, 2);
        assert_eq!(with_comp_a.glb, glb2_url);
        let comparison_a = with_comp_a.comparison.clone().unwrap();
        assert_eq!(comparison_a.opacity, 0.35);
        assert!(comparison_a.left.starts_with("comparisons/"));
        assert!(comparison_a.left.ends_with("/left.png"));
        assert_ne!(comparison_a.left, comparison_a.right);
        let stored_images_a = [
            &comparison_a.left,
            &comparison_a.right,
            &comparison_a.overlay,
            &comparison_a.difference,
        ];
        for (index, url) in stored_images_a.iter().enumerate() {
            assert_eq!(
                fs::read(session_dir.join(url)).unwrap(),
                comp_a_bytes[index]
            );
        }

        let (comp_b, comp_b_bytes) = comparison_sources(&sources.join("comparison-b"), "B", 0.8);
        let with_comp_b = publisher
            .publish_comparison(2, "rev-000002", comp_b)
            .unwrap();
        assert_eq!(with_comp_b.sequence, 2);
        let comparison_b = with_comp_b.comparison.clone().unwrap();
        assert_eq!(comparison_b.opacity, 0.8);
        assert_ne!(comparison_b.left, comparison_a.left);
        assert_eq!(
            fs::read(session_dir.join(&comparison_a.left)).unwrap(),
            comp_a_bytes[0]
        );
        assert_eq!(
            fs::read(session_dir.join(&comparison_b.left)).unwrap(),
            comp_b_bytes[0]
        );

        let manifest_before_invalid = fs::read(session_dir.join(MANIFEST_FILE)).unwrap();
        let glb_count_before = fs::read_dir(session_dir.join("glb")).unwrap().count();
        let comparison_count_before = fs::read_dir(session_dir.join("comparisons"))
            .unwrap()
            .count();
        for bad_opacity in [f64::NAN, f64::INFINITY, -0.01, 1.01] {
            let (mut bad, _) = comparison_sources(&sources.join("comparison-bad"), "BAD", 0.5);
            bad.opacity = bad_opacity;
            let error = publisher
                .publish_comparison(2, "rev-000002", bad)
                .unwrap_err();
            assert!(matches!(error, Error::InvalidInput(_)), "{error}");
        }
        let (mut missing_comp, _) =
            comparison_sources(&sources.join("comparison-missing"), "MISSING", 0.5);
        missing_comp.difference = root.join("does-not-exist.png");
        let error = publisher
            .publish_scene(2, "rev-000002", &glb2, Some(missing_comp))
            .unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error}");
        let missing_glb = root.join("missing.glb");
        let error = publisher
            .publish_scene(2, "rev-000002", &missing_glb, None)
            .unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error}");
        assert_eq!(
            fs::read(session_dir.join(MANIFEST_FILE)).unwrap(),
            manifest_before_invalid
        );
        assert_eq!(
            fs::read_dir(session_dir.join("glb")).unwrap().count(),
            glb_count_before,
            "rejected publish must not leave GLB files"
        );
        assert_eq!(
            fs::read_dir(session_dir.join("comparisons"))
                .unwrap()
                .count(),
            comparison_count_before,
            "rejected publish must not leave comparison directories"
        );

        let failure_three = publisher
            .publish_failure(3, "rev-000003", "overlay failed")
            .unwrap();
        assert_eq!(failure_three.sequence, 3);
        assert_eq!(failure_three.head, "rev-000003");
        assert_eq!(failure_three.displayed, "rev-000002");
        assert_eq!(failure_three.glb, glb2_url);
        assert_eq!(failure_three.comparison.as_ref().unwrap(), &comparison_b);
        assert!(failure_three.error.is_some());

        let manifest_before_stale = fs::read(session_dir.join(MANIFEST_FILE)).unwrap();
        let glb_count_before_stale = fs::read_dir(session_dir.join("glb")).unwrap().count();
        let stale = publisher
            .publish_scene(2, "rev-000002", &glb1, None)
            .unwrap_err();
        assert!(
            matches!(
                stale,
                Error::StaleUpdate {
                    sequence: 2,
                    current_sequence: 3
                }
            ),
            "{stale:?}"
        );
        let stale_with_missing_file = publisher
            .publish_scene(2, "rev-000002", &root.join("missing-stale.glb"), None)
            .unwrap_err();
        assert!(matches!(
            stale_with_missing_file,
            Error::StaleUpdate {
                sequence: 2,
                current_sequence: 3
            }
        ));
        let stale_failure = publisher
            .publish_failure(1, "rev-000001", "late")
            .unwrap_err();
        assert!(matches!(
            stale_failure,
            Error::StaleUpdate {
                sequence: 1,
                current_sequence: 3
            }
        ));
        let (comp_late, _) = comparison_sources(&sources.join("comparison-late"), "LATE", 0.5);
        let stale_comparison = publisher
            .publish_comparison(2, "rev-000002", comp_late)
            .unwrap_err();
        assert!(matches!(
            stale_comparison,
            Error::StaleUpdate {
                sequence: 2,
                current_sequence: 3
            }
        ));
        assert_eq!(
            fs::read(session_dir.join(MANIFEST_FILE)).unwrap(),
            manifest_before_stale
        );
        assert_eq!(
            fs::read_dir(session_dir.join("glb")).unwrap().count(),
            glb_count_before_stale
        );

        let conflict = publisher
            .publish_scene(3, "rev-999999", &glb3, None)
            .unwrap_err();
        assert!(
            matches!(
                conflict,
                Error::SequenceConflict {
                    sequence: 3,
                    ref head,
                    ref current_head
                } if head == "rev-999999" && current_head == "rev-000003"
            ),
            "{conflict:?}"
        );
        let conflict_failure = publisher
            .publish_failure(3, "rev-000004", "conflict")
            .unwrap_err();
        assert!(matches!(conflict_failure, Error::SequenceConflict { .. }));
        assert_eq!(
            fs::read(session_dir.join(MANIFEST_FILE)).unwrap(),
            manifest_before_stale
        );

        let success_three = publisher
            .publish_scene(3, "rev-000003", &glb3, None)
            .unwrap();
        assert_eq!(success_three.sequence, 3);
        assert_eq!(success_three.displayed, "rev-000003");
        assert!(success_three.error.is_none());
        assert!(success_three.comparison.is_none());

        let undo = publisher
            .publish_scene(4, "rev-000001", &glb1_redo, None)
            .unwrap();
        assert_eq!(undo.sequence, 4);
        assert_eq!(undo.head, "rev-000001");
        assert_eq!(undo.displayed, "rev-000001");
        assert!(undo.error.is_none());
        assert!(undo.comparison.is_none());
        assert_ne!(undo.glb, glb1_url);
        assert_eq!(
            fs::read(session_dir.join(&undo.glb)).unwrap(),
            b"GLB-ONE-REDO"
        );
        assert_eq!(fs::read(session_dir.join(&glb1_url)).unwrap(), b"GLB-ONE");

        let (comp_c, comp_c_bytes) = comparison_sources(&sources.join("comparison-c"), "C", 0.6);
        let undo_with_comp = publisher
            .publish_comparison(4, "rev-000001", comp_c)
            .unwrap();
        let comparison_c = undo_with_comp.comparison.clone().unwrap();
        assert_eq!(comparison_c.opacity, 0.6);
        let retry_same_head = publisher
            .publish_scene(4, "rev-000001", &glb1_retry, None)
            .unwrap();
        assert_eq!(retry_same_head.sequence, 4);
        assert_eq!(retry_same_head.head, "rev-000001");
        assert_eq!(retry_same_head.displayed, "rev-000001");
        assert_eq!(retry_same_head.comparison.as_ref().unwrap(), &comparison_c);
        assert_ne!(retry_same_head.glb, undo.glb);
        assert_eq!(
            fs::read(session_dir.join(&retry_same_head.glb)).unwrap(),
            b"GLB-ONE-RETRY"
        );
        assert_eq!(
            fs::read(session_dir.join(&comparison_c.left)).unwrap(),
            comp_c_bytes[0]
        );
        assert_eq!(
            fs::read(session_dir.join(&undo.glb)).unwrap(),
            b"GLB-ONE-REDO"
        );

        let (comp_d, _) = comparison_sources(&sources.join("comparison-d"), "D", 0.5);
        let wrong_revision = publisher
            .publish_comparison(4, "rev-000002", comp_d.clone())
            .unwrap_err();
        assert!(matches!(wrong_revision, Error::SequenceConflict { .. }));
        let wrong_sequence = publisher
            .publish_comparison(5, "rev-000001", comp_d)
            .unwrap_err();
        assert!(matches!(wrong_sequence, Error::InvalidInput(_)));

        let fresh = Publisher::open(&session_dir, "chair").unwrap();
        assert_eq!(fresh.manifest().unwrap().unwrap().sequence, 4);
        let stale_from_fresh = fresh
            .publish_scene(3, "rev-000003", &glb3, None)
            .unwrap_err();
        assert!(matches!(
            stale_from_fresh,
            Error::StaleUpdate {
                sequence: 3,
                current_sequence: 4
            }
        ));
        let (comp_e, _) = comparison_sources(&sources.join("comparison-e"), "E", 0.25);
        let continued = fresh
            .publish_scene(5, "rev-000004", &glb4, Some(comp_e))
            .unwrap();
        assert_eq!(continued.sequence, 5);
        assert_eq!(continued.displayed, "rev-000004");
        assert_eq!(continued.comparison.as_ref().unwrap().opacity, 0.25);

        let wrong_scene = Publisher::open(&session_dir, "other").unwrap_err();
        assert!(matches!(wrong_scene, Error::InvalidInput(_)));
        let corrupt_dir = root.join("corrupt");
        write_file(&corrupt_dir.join(MANIFEST_FILE), b"{not json");
        assert!(matches!(
            Publisher::open(&corrupt_dir, "chair").unwrap_err(),
            Error::CorruptManifest(_)
        ));
        let missing_field_dir = root.join("missing-field");
        write_file(
            &missing_field_dir.join(MANIFEST_FILE),
            br#"{"scene":"chair","sequence":1,"head":"rev-1","displayed":"rev-1"}"#,
        );
        assert!(matches!(
            Publisher::open(&missing_field_dir, "chair").unwrap_err(),
            Error::CorruptManifest(_)
        ));
    }

    #[test]
    fn publish_empty_clears_frame_and_supports_sequence_zero() {
        let temp = TempDir::new("empty");
        let root = temp.path();
        let session_dir = root.join("viewer");
        let glb_source = root.join("frame.glb");
        write_file(&glb_source, b"GLB-FRAME");
        let (comparison, _) = comparison_sources(&root.join("comparison"), "EMPTY", 0.5);

        let publisher = Publisher::open(&session_dir, "chair").unwrap();
        let started_empty = publisher.publish_empty(0, "rev-000000").unwrap();
        assert_eq!(started_empty.scene, "chair");
        assert_eq!(started_empty.sequence, 0);
        assert_eq!(started_empty.head, "rev-000000");
        assert_eq!(started_empty.displayed, "");
        assert_eq!(started_empty.glb, "");
        assert!(started_empty.error.is_none());
        assert!(started_empty.comparison.is_none());
        let disk_value: Value =
            serde_json::from_slice(&fs::read(session_dir.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(disk_value["sequence"].as_u64(), Some(0));
        assert_eq!(disk_value["displayed"], "");
        assert_eq!(disk_value["glb"], "");
        assert!(disk_value.get("error").is_none());
        assert!(disk_value.get("comparison").is_none());
        assert!(!session_dir.join("glb").exists());
        assert!(!session_dir.join("comparisons").exists());

        let frame = publisher
            .publish_scene(1, "rev-000001", &glb_source, Some(comparison))
            .unwrap();
        assert_eq!(frame.displayed, "rev-000001");
        assert!(frame.comparison.is_some());
        let glb_url = frame.glb.clone();
        let comparison_url = frame.comparison.clone().unwrap().left;

        let cleared = publisher.publish_empty(2, "rev-000002").unwrap();
        assert_eq!(cleared.sequence, 2);
        assert_eq!(cleared.head, "rev-000002");
        assert_eq!(cleared.displayed, "");
        assert_eq!(cleared.glb, "");
        assert!(cleared.error.is_none());
        assert!(cleared.comparison.is_none());
        let cleared_value: Value =
            serde_json::from_slice(&fs::read(session_dir.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(cleared_value["sequence"].as_u64(), Some(2));
        assert_eq!(cleared_value["head"], "rev-000002");
        assert_eq!(cleared_value["displayed"], "");
        assert_eq!(cleared_value["glb"], "");
        assert!(cleared_value.get("error").is_none());
        assert!(cleared_value.get("comparison").is_none());
        assert_eq!(fs::read(session_dir.join(&glb_url)).unwrap(), b"GLB-FRAME");
        assert!(session_dir.join(&comparison_url).exists());

        let manifest_before_stale = fs::read(session_dir.join(MANIFEST_FILE)).unwrap();
        let stale = publisher.publish_empty(1, "rev-000001").unwrap_err();
        assert!(matches!(
            stale,
            Error::StaleUpdate {
                sequence: 1,
                current_sequence: 2
            }
        ));
        let conflict = publisher.publish_empty(2, "rev-999999").unwrap_err();
        assert!(matches!(
            conflict,
            Error::SequenceConflict {
                sequence: 2,
                ref head,
                ref current_head
            } if head == "rev-999999" && current_head == "rev-000002"
        ));
        assert_eq!(
            fs::read(session_dir.join(MANIFEST_FILE)).unwrap(),
            manifest_before_stale
        );

        let retried = publisher.publish_empty(2, "rev-000002").unwrap();
        assert_eq!(retried.sequence, 2);
        assert_eq!(retried.head, "rev-000002");
        assert_eq!(retried.displayed, "");
        assert_eq!(retried.glb, "");
        assert!(retried.error.is_none());
        assert!(retried.comparison.is_none());
    }

    #[test]
    fn separate_publisher_instances_update_running_server_with_immutable_assets() {
        let temp = TempDir::new("running");
        let root = temp.path();
        let session_dir = root.join("viewer");
        let html = b"<html>viewer</html>";
        let glb1_source = root.join("one.glb");
        write_file(&glb1_source, b"GLB-ONE");
        let glb2_source = root.join("two.glb");
        write_file(&glb2_source, b"GLB-TWO");

        let publisher_one = Publisher::open(&session_dir, "chair").unwrap();
        let first = publisher_one
            .publish_scene(1, "rev-000001", &glb1_source, None)
            .unwrap();
        let server = RunningServer::start(&session_dir, html);
        let manifest1 = manifest_json(server.addr);
        assert_eq!(manifest1["sequence"].as_u64(), Some(1));
        assert_eq!(manifest1["displayed"], "rev-000001");
        assert_eq!(
            get(server.addr, &format!("/{}", first.glb)).body,
            b"GLB-ONE"
        );

        let publisher_two = Publisher::open(&session_dir, "chair").unwrap();
        let failed = publisher_two
            .publish_failure(2, "rev-000002", "export failed")
            .unwrap();
        assert_eq!(failed.displayed, "rev-000001");
        let manifest2 = manifest_json(server.addr);
        assert_eq!(manifest2["sequence"].as_u64(), Some(2));
        assert_eq!(manifest2["head"], "rev-000002");
        assert_eq!(manifest2["displayed"], "rev-000001");
        assert_eq!(manifest2["glb"], first.glb.as_str());
        assert_eq!(manifest2["error"], "export failed");
        let stale_glb = get(server.addr, &format!("/{}", first.glb));
        assert_eq!(stale_glb.status, 200);
        assert_eq!(stale_glb.body, b"GLB-ONE");
        assert_eq!(stale_glb.header("cache-control"), Some(IMMUTABLE_CACHE));

        let publisher_three = Publisher::open(&session_dir, "chair").unwrap();
        let (comparison, comparison_bytes) =
            comparison_sources(&root.join("comparison"), "SRV", 0.45);
        let success = publisher_three
            .publish_scene(2, "rev-000002", &glb2_source, Some(comparison))
            .unwrap();
        let manifest3 = manifest_json(server.addr);
        assert_eq!(manifest3["sequence"].as_u64(), Some(2));
        assert_eq!(manifest3["head"], "rev-000002");
        assert_eq!(manifest3["displayed"], "rev-000002");
        assert_eq!(manifest3["glb"], success.glb.as_str());
        assert_ne!(manifest3["glb"].as_str(), Some(first.glb.as_str()));
        assert!(manifest3.get("error").is_none());
        let comparison_value = manifest3["comparison"].as_object().unwrap();
        assert_eq!(comparison_value["opacity"].as_f64(), Some(0.45));
        let success_comparison = success.comparison.clone().unwrap();
        for (key, url, bytes) in [
            (
                "left",
                success_comparison.left.as_str(),
                &comparison_bytes[0],
            ),
            (
                "right",
                success_comparison.right.as_str(),
                &comparison_bytes[1],
            ),
            (
                "overlay",
                success_comparison.overlay.as_str(),
                &comparison_bytes[2],
            ),
            (
                "difference",
                success_comparison.difference.as_str(),
                &comparison_bytes[3],
            ),
        ] {
            assert_eq!(comparison_value[key].as_str(), Some(url));
            let response = get(server.addr, &format!("/{url}"));
            assert_eq!(response.status, 200);
            assert_eq!(response.body, *bytes);
            assert_eq!(response.header("content-type"), Some("image/png"));
            assert_eq!(response.header("cache-control"), Some(IMMUTABLE_CACHE));
        }
        assert_eq!(
            get(server.addr, &format!("/{}", first.glb)).body,
            b"GLB-ONE"
        );
        assert_eq!(
            get(server.addr, &format!("/{}", success.glb)).body,
            b"GLB-TWO"
        );

        let publisher_comp = Publisher::open(&session_dir, "chair").unwrap();
        let (replacement_comp, replacement_bytes) =
            comparison_sources(&root.join("comparison-replacement"), "REPL", 0.7);
        let replaced = publisher_comp
            .publish_comparison(2, "rev-000002", replacement_comp)
            .unwrap();
        assert_eq!(replaced.sequence, 2);
        assert_eq!(replaced.glb, success.glb);
        let replacement = replaced.comparison.clone().unwrap();
        assert_ne!(replacement.left, success_comparison.left);
        let manifest4 = manifest_json(server.addr);
        assert_eq!(manifest4["sequence"].as_u64(), Some(2));
        assert_eq!(manifest4["glb"], success.glb.as_str());
        assert_eq!(
            manifest4["comparison"]["left"].as_str(),
            Some(replacement.left.as_str())
        );
        assert_eq!(manifest4["comparison"]["opacity"].as_f64(), Some(0.7));
        assert_eq!(
            get(server.addr, &format!("/{}", replacement.left)).body,
            replacement_bytes[0]
        );
        assert_eq!(
            get(server.addr, &format!("/{}", success_comparison.left)).body,
            comparison_bytes[0]
        );

        let publisher_five = Publisher::open(&session_dir, "chair").unwrap();
        let failure_three = publisher_five
            .publish_failure(3, "rev-000003", "late failure")
            .unwrap();
        assert_eq!(failure_three.displayed, "rev-000002");
        let manifest5 = manifest_json(server.addr);
        assert_eq!(manifest5["sequence"].as_u64(), Some(3));
        assert_eq!(manifest5["head"], "rev-000003");
        assert_eq!(manifest5["displayed"], "rev-000002");
        assert_eq!(manifest5["glb"], success.glb.as_str());
        assert_eq!(manifest5["error"], "late failure");
        assert_eq!(
            manifest5["comparison"]["left"].as_str(),
            Some(replacement.left.as_str())
        );
        assert_eq!(
            get(server.addr, &format!("/{}", success.glb)).body,
            b"GLB-TWO"
        );

        let publisher_six = Publisher::open(&session_dir, "chair").unwrap();
        let stale = publisher_six
            .publish_scene(2, "rev-000002", &glb1_source, None)
            .unwrap_err();
        assert!(matches!(
            stale,
            Error::StaleUpdate {
                sequence: 2,
                current_sequence: 3
            }
        ));
        let (late_comp, _) = comparison_sources(&root.join("comparison-late"), "LATE", 0.2);
        let stale_comp = publisher_six
            .publish_comparison(2, "rev-000002", late_comp)
            .unwrap_err();
        assert!(matches!(
            stale_comp,
            Error::StaleUpdate {
                sequence: 2,
                current_sequence: 3
            }
        ));
        let manifest6 = manifest_json(server.addr);
        assert_eq!(manifest6["sequence"].as_u64(), Some(3));
        assert_eq!(manifest6["head"], "rev-000003");
        assert_eq!(manifest6["comparison"]["opacity"].as_f64(), Some(0.7));

        let missing_dir = root.join("missing-viewer");
        let missing_server = RunningServer::start(&missing_dir, html);
        assert!(missing_server.addr.ip().is_loopback());
        assert_eq!(get(missing_server.addr, "/").status, 200);
        assert_eq!(get(missing_server.addr, "/manifest.json").status, 404);
        missing_server.stop();
        server.stop();
    }

    #[test]
    fn concurrent_http_reads_see_atomic_manifest_and_complete_immutable_assets() {
        let temp = TempDir::new("concurrent");
        let root = temp.path();
        let session_dir = root.join("viewer");
        let html = b"<html>concurrent</html>";
        let publisher = Publisher::open(&session_dir, "chair").unwrap();
        let initial_source = root.join("src-0.glb");
        let padding = "x".repeat(16 * 1024);
        write_file(
            &initial_source,
            format!("GLB|rev-000000|0|{padding}").as_bytes(),
        );
        publisher
            .publish_scene(1, "rev-000000", &initial_source, None)
            .unwrap();
        let server = RunningServer::start(&session_dir, html);

        let reader_count = 5;
        let loops_per_reader = 20;
        let mut readers = Vec::new();
        for reader in 0..reader_count {
            let addr = server.addr;
            readers.push(thread::spawn(
                move || -> Result<(), String> {
                    let mut last_sequence = 0u64;
                    for iteration in 0..loops_per_reader {
                        let manifest_response = request(addr, "GET", "/manifest.json");
                        if manifest_response.status != 200 {
                            return Err(format!(
                                "reader {reader} iteration {iteration}: manifest status {}",
                                manifest_response.status
                            ));
                        }
                        let cache = manifest_response.header("cache-control").unwrap_or("");
                        if !cache.contains("no-store") || !cache.contains("no-cache") {
                            return Err(format!("manifest cache header was {cache}"));
                        }
                        let value: Value = serde_json::from_slice(&manifest_response.body)
                            .map_err(|err| format!("reader {reader}: manifest JSON: {err}"))?;
                        let sequence = value
                            .get("sequence")
                            .and_then(Value::as_u64)
                            .ok_or_else(|| "missing sequence".to_string())?;
                        if sequence < last_sequence {
                            return Err(format!(
                                "reader {reader}: sequence went backwards {last_sequence} -> {sequence}"
                            ));
                        }
                        last_sequence = sequence;
                        let head = value
                            .get("head")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "missing head".to_string())?;
                        let displayed = value
                            .get("displayed")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "missing displayed".to_string())?;
                        let glb_url = value
                            .get("glb")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "missing glb".to_string())?;
                        if head.is_empty()
                            || displayed.is_empty()
                            || !glb_url.starts_with("glb/")
                            || glb_url.starts_with('/')
                        {
                            return Err(format!("invalid manifest fields: {value}"));
                        }
                        let glb_response = request(addr, "GET", &format!("/{glb_url}"));
                        if glb_response.status != 200 {
                            return Err(format!(
                                "reader {reader}: glb {glb_url} status {}",
                                glb_response.status
                            ));
                        }
                        if glb_response.header("cache-control") != Some(IMMUTABLE_CACHE) {
                            return Err("glb response was not immutable".to_string());
                        }
                        let expected_glb = format!("GLB|{displayed}|");
                        if !glb_response.body.starts_with(expected_glb.as_bytes()) {
                            return Err(format!(
                                "reader {reader}: GLB body did not match displayed {displayed}"
                            ));
                        }
                        if let Some(comparison) = value.get("comparison") {
                            let object = comparison
                                .as_object()
                                .ok_or_else(|| "comparison was not an object".to_string())?;
                            for key in ["left", "right", "overlay", "difference"] {
                                let url = object
                                    .get(key)
                                    .and_then(Value::as_str)
                                    .ok_or_else(|| format!("missing comparison {key}"))?;
                                if !url.starts_with("comparisons/") {
                                    return Err(format!("invalid comparison URL {url}"));
                                }
                                let image = request(addr, "GET", &format!("/{url}"));
                                if image.status != 200 {
                                    return Err(format!(
                                        "reader {reader}: image {url} status {}",
                                        image.status
                                    ));
                                }
                                if image.header("content-type") != Some("image/png") {
                                    return Err("image content type mismatch".to_string());
                                }
                                let expected_image = format!("IMG|{displayed}|");
                                if !image.body.starts_with(expected_image.as_bytes()) {
                                    return Err(format!(
                                        "reader {reader}: image body did not match displayed {displayed}/{key}"
                                    ));
                                }
                            }
                        }
                        if iteration % 5 == 0 {
                            let page = request(addr, "GET", "/");
                            if page.status != 200 || page.body != html {
                                return Err(format!("reader {reader}: page mismatch"));
                            }
                        }
                    }
                    Ok(())
                },
            ));
        }

        for step in 2..=25u64 {
            let head = if step % 5 == 0 {
                "rev-000001".to_string()
            } else {
                format!("rev-{step:06}")
            };
            let glb_source = root.join(format!("src-{step}.glb"));
            let payload = format!("GLB|{head}|{step}|{}", "y".repeat(16 * 1024));
            write_file(&glb_source, payload.as_bytes());
            let writer = Publisher::open(&session_dir, "chair").unwrap();
            if step % 7 == 0 {
                let failure = writer
                    .publish_failure(step, &head, &format!("failure {step}"))
                    .unwrap();
                assert_eq!(failure.sequence, step);
                let retry = writer
                    .publish_scene(step, &head, &glb_source, None)
                    .unwrap();
                assert_eq!(retry.displayed, head);
                assert!(retry.error.is_none());
            } else {
                let comparison = if step % 3 == 0 {
                    let opacity = 0.25 + (step % 4) as f64 * 0.1;
                    let (files, _) = comparison_sources(
                        &root.join(format!("comparison-src-{step}")),
                        &format!("IMG|{head}|{step}"),
                        opacity,
                    );
                    Some(files)
                } else {
                    None
                };
                let published = writer
                    .publish_scene(step, &head, &glb_source, comparison)
                    .unwrap();
                assert_eq!(published.sequence, step);
                assert_eq!(published.displayed, head);
                if step % 4 == 0 {
                    let (files, _) = comparison_sources(
                        &root.join(format!("comparison-src-{step}-same")),
                        &format!("IMG|{head}|{step}-same"),
                        0.5,
                    );
                    let updated = writer.publish_comparison(step, &head, files).unwrap();
                    assert_eq!(updated.sequence, step);
                }
            }
            thread::sleep(Duration::from_millis(2));
        }

        for reader in readers {
            reader.join().unwrap().unwrap();
        }
        server.stop();
    }
}
