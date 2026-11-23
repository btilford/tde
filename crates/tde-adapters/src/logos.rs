//! Agent logos, found on this machine at run time (never shipped with tde).
//!
//! For each agent tde looks in its local install for an image: the hicolor icon
//! theme (where the Claude desktop app puts its icons), Hermes' `assets/` folder, and
//! the npm package folders opencode and pi install into. `agents.<name>.logo` in the
//! config overrides that or fills it in. Discovery only lists directories and reads
//! file metadata; the chosen file is read when it is drawn.
//!
//! PNG is uploaded as is (the terminal scales it into the slot). SVG is rasterized
//! once to the slot's pixel size and cached as PNG under the tde cache dir, keyed by
//! the file's path, modification time and size, and the pixel size.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use tde_core::AgentsConfig;
use tde_core::config::resolve_config_path;

/// Where discovery looks. [`Roots::system`] for this machine; tests build their own
/// under a scratch directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Roots {
    /// The home directory (Hermes installs under `~/.hermes`).
    pub home: Option<PathBuf>,
    /// XDG data dirs, most specific first: each may hold `icons/hicolor` and `pixmaps`.
    pub data_dirs: Vec<PathBuf>,
    /// Folders npm, bun and friends install global packages into (`.../node_modules`).
    pub node_modules: Vec<PathBuf>,
    /// pi's own package folder, when `PI_PACKAGE_DIR` names one.
    pub pi_package_dir: Option<PathBuf>,
}

impl Roots {
    /// This machine's roots, from `HOME`, `XDG_DATA_HOME`, `XDG_DATA_DIRS` and
    /// `PI_PACKAGE_DIR`, plus the usual global `node_modules` folders.
    pub fn system() -> Self {
        let home = dirs::home_dir();
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        let mut data_dirs = Vec::new();
        match env("XDG_DATA_HOME") {
            Some(d) => data_dirs.push(PathBuf::from(d)),
            None => data_dirs.extend(home.as_ref().map(|h| h.join(".local/share"))),
        }
        match env("XDG_DATA_DIRS") {
            Some(d) => data_dirs.extend(std::env::split_paths(&d)),
            None => data_dirs.extend(["/usr/local/share", "/usr/share"].map(PathBuf::from)),
        }
        let mut node_modules: Vec<PathBuf> = [
            "/usr/lib/node_modules",
            "/usr/local/lib/node_modules",
            "/opt/homebrew/lib/node_modules",
        ]
        .map(PathBuf::from)
        .into();
        if let Some(h) = &home {
            for rel in [
                ".npm-global/lib/node_modules",
                ".local/lib/node_modules",
                ".bun/install/global/node_modules",
            ] {
                node_modules.push(h.join(rel));
            }
        }
        Self {
            home,
            data_dirs,
            node_modules,
            pi_package_dir: env("PI_PACKAGE_DIR").map(PathBuf::from),
        }
    }
}

/// An image file format tde can draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// PNG, uploaded as is.
    Png,
    /// SVG, rasterized once and cached.
    Svg,
}

impl Format {
    /// The format a path's extension names.
    pub fn of(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "png" => Some(Self::Png),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }
}

/// The largest logo file tde reads: 1 MiB. A logo fills two cells; a file this big
/// is almost certainly the wrong file, and it would be base64-encoded through tmux
/// on every start.
pub const MAX_LOGO_BYTES: u64 = 1 << 20;

/// Where a logo came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// `agents.<name>.logo` in the config.
    Config,
    /// The agent's local install.
    Install,
}

/// A logo file for an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logo {
    /// The agent program.
    pub agent: String,
    /// The image file.
    pub path: PathBuf,
    /// Its format.
    pub format: Format,
    /// Where it came from.
    pub origin: Origin,
}

/// Why an agent has no logo to draw.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LogoError {
    /// Nothing found in the install, and the config names none.
    #[error("no logo found in its install; set agents.{0}.logo")]
    NotFound(String),
    /// The configured file does not exist or cannot be read.
    #[error("agents.{agent}.logo: {}: not found", path.display())]
    Missing {
        /// The agent.
        agent: String,
        /// The configured path, resolved.
        path: PathBuf,
    },
    /// The configured file is neither PNG nor SVG.
    #[error("agents.{agent}.logo: {}: not a .png or .svg", path.display())]
    Unsupported {
        /// The agent.
        agent: String,
        /// The configured path, resolved.
        path: PathBuf,
    },
    /// The file is over [`MAX_LOGO_BYTES`].
    #[error("{}: {len} bytes, over the 1 MiB limit for a logo", path.display())]
    TooBig {
        /// The file.
        path: PathBuf,
        /// Its size.
        len: u64,
    },
    /// The image could not be read or rasterized.
    #[error("{}: {message}", path.display())]
    Bad {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        message: String,
    },
}

/// The logo for `agent`: the config's, else the one in its install.
pub fn find(
    agent: &str,
    config: &AgentsConfig,
    config_path: &Path,
    roots: &Roots,
) -> Result<Logo, LogoError> {
    if let Some(raw) = config.get(agent).and_then(|a| a.logo.as_deref()) {
        let path = resolve_config_path(raw, config_path);
        let Some(format) = Format::of(&path) else {
            return Err(LogoError::Unsupported {
                agent: agent.to_owned(),
                path,
            });
        };
        if !path.exists() {
            return Err(LogoError::Missing {
                agent: agent.to_owned(),
                path,
            });
        }
        check_size(&path)?;
        return Ok(Logo {
            agent: agent.to_owned(),
            path,
            format,
            origin: Origin::Config,
        });
    }
    discover(agent, roots)
        .and_then(|path| {
            Format::of(&path).map(|format| Logo {
                agent: agent.to_owned(),
                path,
                format,
                origin: Origin::Install,
            })
        })
        .ok_or_else(|| LogoError::NotFound(agent.to_owned()))
}

/// [`LogoError::TooBig`] for a file over [`MAX_LOGO_BYTES`].
/// Also refuses anything that is not a regular file: opening a FIFO blocks, and a
/// device such as `/dev/zero` never ends.
fn check_size(path: &Path) -> Result<(), LogoError> {
    let m = fs::metadata(path).map_err(|e| LogoError::Bad {
        path: path.to_owned(),
        message: e.to_string(),
    })?;
    if !m.is_file() {
        return Err(LogoError::Bad {
            path: path.to_owned(),
            message: "not a regular file".to_owned(),
        });
    }
    if m.len() > MAX_LOGO_BYTES {
        return Err(LogoError::TooBig {
            path: path.to_owned(),
            len: m.len(),
        });
    }
    Ok(())
}

/// Read a logo, at most [`MAX_LOGO_BYTES`]: checked first with [`check_size`], then
/// read through `take`, so a file that grows (or lies about its size) still stops.
fn read_bounded(path: &Path) -> Result<Vec<u8>, LogoError> {
    use std::io::Read as _;
    check_size(path)?;
    let bad = |e: std::io::Error| LogoError::Bad {
        path: path.to_owned(),
        message: e.to_string(),
    };
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(bad)?
        .take(MAX_LOGO_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(bad)?;
    let len = bytes.len() as u64;
    if len > MAX_LOGO_BYTES {
        return Err(LogoError::TooBig {
            path: path.to_owned(),
            len,
        });
    }
    Ok(bytes)
}

/// The icon-theme names an agent's desktop app or package installs its icon under.
fn icon_names(agent: &str) -> Vec<String> {
    let mut names = match agent {
        "claude" => vec![
            "claude-desktop".to_owned(),
            "com.anthropic.Claude".to_owned(),
        ],
        _ => Vec::new(),
    };
    names.push(agent.to_owned());
    names.push(format!("{agent}-desktop"));
    names
}

/// The npm package names an agent installs as.
fn packages(agent: &str) -> &'static [&'static str] {
    match agent {
        "claude" => &["@anthropic-ai/claude-code"],
        "opencode" => &["opencode-ai", "opencode"],
        "pi" => &["pi-coding-agent", "@mariozechner/pi-coding-agent"],
        _ => &[],
    }
}

/// The smallest PNG at least this many pixels tall is preferred: enough for a
/// two-cell slot on a high-density screen, without uploading a 1024px icon.
const PREFERRED_PX: u32 = 64;

/// Look for `agent`'s logo in its install. Checks only names and metadata.
pub fn discover(agent: &str, roots: &Roots) -> Option<PathBuf> {
    if agent == "hermes"
        && let Some(home) = &roots.home
    {
        let assets = home.join(".hermes/hermes-agent/assets");
        for name in ["icon-master.svg", "icon-master-dark.svg"] {
            let p = assets.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let names = icon_names(agent);
    for dir in &roots.data_dirs {
        if let Some(p) = hicolor(&dir.join("icons/hicolor"), &names) {
            return Some(p);
        }
        for name in &names {
            for ext in ["svg", "png"] {
                let p = dir.join("pixmaps").join(format!("{name}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    let mut package_dirs: Vec<PathBuf> = Vec::new();
    if agent == "pi" {
        package_dirs.extend(roots.pi_package_dir.clone());
    }
    for nm in &roots.node_modules {
        for pkg in packages(agent) {
            package_dirs.push(nm.join(pkg));
        }
    }
    package_dirs
        .iter()
        .filter(|d| d.is_dir())
        .find_map(|d| in_package(d, agent))
}

/// The best icon in a hicolor theme dir: the smallest PNG of at least
/// [`PREFERRED_PX`], else the scalable SVG, else the largest PNG.
fn hicolor(theme: &Path, names: &[String]) -> Option<PathBuf> {
    let entries = fs::read_dir(theme).ok()?;
    let mut pngs: Vec<(u32, PathBuf)> = Vec::new();
    let mut svg = None;
    let mut sizes: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    sizes.sort();
    for size_dir in sizes {
        let Some(dir_name) = size_dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let apps = size_dir.join("apps");
        for name in names {
            if dir_name == "scalable" {
                let p = apps.join(format!("{name}.svg"));
                if svg.is_none() && p.is_file() {
                    svg = Some(p);
                }
                continue;
            }
            // `48x48`, and `128x128@2` (doubled for high density).
            let (dims, scale) = match dir_name.split_once('@') {
                Some((d, s)) => (d, s.parse::<u32>().unwrap_or(1)),
                None => (dir_name, 1),
            };
            let Some(px) = dims
                .split_once('x')
                .and_then(|(_, h)| h.parse::<u32>().ok())
            else {
                continue;
            };
            let p = apps.join(format!("{name}.png"));
            if p.is_file() {
                pngs.push((px.saturating_mul(scale), p));
            }
        }
    }
    pngs.sort_by_key(|(px, _)| *px);
    if let Some((_, p)) = pngs.iter().find(|(px, _)| *px >= PREFERRED_PX) {
        return Some(p.clone());
    }
    svg.or_else(|| pngs.pop().map(|(_, p)| p))
}

/// A logo inside an npm package: `logo`, `icon` or the agent's name, as SVG or PNG,
/// at the top or in `assets`, `media`, `images`, `docs` or `resources`.
fn in_package(dir: &Path, agent: &str) -> Option<PathBuf> {
    let stems = [
        "logo".to_owned(),
        format!("{agent}-logo"),
        "icon".to_owned(),
        agent.to_owned(),
    ];
    for sub in ["", "assets", "media", "images", "docs", "resources"] {
        for stem in &stems {
            for ext in ["svg", "png"] {
                let p = dir.join(sub).join(format!("{stem}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// The cache key for a rasterized SVG: its path, modification time and size, and
/// the pixel size it was drawn at. Stable across runs and builds (FNV-1a, 64-bit).
pub fn cache_key(path: &Path, mtime_ns: u128, len: u64, px: (u32, u32)) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        // A separator, so ("ab", "c") and ("a", "bc") differ.
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    feed(path.as_os_str().as_encoded_bytes());
    feed(&mtime_ns.to_le_bytes());
    feed(&len.to_le_bytes());
    feed(&px.0.to_le_bytes());
    feed(&px.1.to_le_bytes());
    format!("{h:016x}-{}x{}", px.0, px.1)
}

/// The PNG bytes to upload for `logo`, `px` being the slot's size in pixels. A PNG
/// is read as is; an SVG is rasterized into `cache_dir` on first use and read from
/// there after. With no cache dir, the SVG is rasterized every time.
pub fn png_bytes(
    logo: &Logo,
    px: (u32, u32),
    cache_dir: Option<&Path>,
) -> Result<Vec<u8>, LogoError> {
    let bad = |message: String| LogoError::Bad {
        path: logo.path.clone(),
        message,
    };
    check_size(&logo.path)?;
    match logo.format {
        Format::Png => {
            let bytes = read_bounded(&logo.path)?;
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Err(bad("not a PNG file".to_owned()));
            }
            Ok(bytes)
        }
        Format::Svg => {
            let meta = fs::metadata(&logo.path).map_err(|e| bad(e.to_string()))?;
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let cached = cache_dir.map(|d| {
                d.join("logos").join(format!(
                    "{}.png",
                    cache_key(&logo.path, mtime, meta.len(), px)
                ))
            });
            if let Some(c) = &cached
                && let Ok(bytes) = read_bounded(c)
            {
                return Ok(bytes);
            }
            let svg = read_bounded(&logo.path)?;
            let png = rasterize(&svg, px).map_err(bad)?;
            if let Some(c) = &cached {
                // A cache that cannot be written only costs a re-rasterize next time.
                let _ = c.parent().map(fs::create_dir_all);
                let _ = fs::write(c, &png);
            }
            Ok(png)
        }
    }
}

/// Draw an SVG into a transparent `px` box, scaled to fit and centered, as PNG.
pub fn rasterize(svg: &[u8], px: (u32, u32)) -> Result<Vec<u8>, String> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).map_err(|e| e.to_string())?;
    let (w, h) = (px.0.max(1), px.1.max(1));
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("empty pixel size")?;
    let size = tree.size();
    #[expect(clippy::cast_precision_loss, reason = "pixel sizes are small")]
    let (fw, fh) = (w as f32, h as f32);
    let scale = (fw / size.width()).min(fh / size.height());
    let dx = size.width().mul_add(-scale, fw) / 2.0;
    let dy = size.height().mul_add(-scale, fh) / 2.0;
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
