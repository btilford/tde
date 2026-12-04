use std::fs;
use std::path::{Path, PathBuf};

use tde_core::AgentsConfig;

use super::*;

/// An invented two-tone square, standing in for a logo.
const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#3366cc"/><circle cx="5" cy="5" r="3" fill="#ffcc00"/></svg>"##;

/// Not a real image: only the PNG signature, which is all tde checks before upload.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tde-logos-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn touch(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, bytes).expect("write");
}

/// An invented machine: a home, one data dir and one node_modules, all empty.
fn roots(dir: &Path) -> Roots {
    Roots {
        home: Some(dir.join("home")),
        data_dirs: vec![dir.join("share")],
        node_modules: vec![dir.join("lib/node_modules")],
        pi_package_dir: None,
        app_dirs: vec![dir.join("Applications")],
    }
}

#[test]
fn claude_comes_from_the_hicolor_theme_preferring_a_64px_png() {
    let dir = scratch("hicolor");
    let r = roots(&dir);
    let apps = |size: &str| dir.join(format!("share/icons/hicolor/{size}/apps"));
    touch(&apps("16x16").join("claude-desktop.png"), PNG);
    touch(&apps("scalable").join("claude-desktop.svg"), SVG.as_bytes());
    assert_eq!(
        discover("claude", &r),
        Some(apps("scalable").join("claude-desktop.svg")),
        "no PNG of 64px or more: the scalable svg"
    );
    touch(&apps("256x256").join("claude-desktop.png"), PNG);
    assert_eq!(
        discover("claude", &r),
        Some(apps("256x256").join("claude-desktop.png")),
        "a big enough PNG needs no rasterizing"
    );
    fs::remove_dir_all(apps("scalable")).expect("rm");
    fs::remove_dir_all(apps("256x256")).expect("rm");
    assert_eq!(
        discover("claude", &r),
        Some(apps("16x16").join("claude-desktop.png")),
        "only a small PNG: the largest there is"
    );
    touch(&apps("256x256").join("claude-desktop.png"), PNG);
    touch(&apps("128x128").join("claude-desktop.png"), PNG);
    touch(&apps("48x48").join("claude-desktop.png"), PNG);
    touch(&apps("32x32@2").join("claude-desktop.png"), PNG);
    assert_eq!(
        discover("claude", &r),
        Some(apps("32x32@2").join("claude-desktop.png")),
        "the smallest of at least 64px, @2 counted double"
    );
}

#[test]
fn hermes_comes_from_its_assets_light_before_dark() {
    let dir = scratch("hermes");
    let r = roots(&dir);
    let assets = dir.join("home/.hermes/hermes-agent/assets");
    assert_eq!(discover("hermes", &r), None);
    touch(&assets.join("icon-master-dark.svg"), SVG.as_bytes());
    assert_eq!(
        discover("hermes", &r),
        Some(assets.join("icon-master-dark.svg"))
    );
    touch(&assets.join("icon-master.svg"), SVG.as_bytes());
    assert_eq!(discover("hermes", &r), Some(assets.join("icon-master.svg")));
}

#[test]
fn opencode_and_pi_come_from_their_packages_or_pixmaps() {
    let dir = scratch("packages");
    let mut r = roots(&dir);
    assert_eq!(discover("opencode", &r), None);
    assert_eq!(discover("pi", &r), None);

    let oc = dir.join("lib/node_modules/opencode-ai/assets/logo.svg");
    touch(&oc, SVG.as_bytes());
    assert_eq!(discover("opencode", &r), Some(oc));

    let pixmap = dir.join("share/pixmaps/pi.png");
    touch(&pixmap, PNG);
    assert_eq!(discover("pi", &r), Some(pixmap.clone()), "pixmaps");

    let pkg = dir.join("pkg/pi");
    let own = pkg.join("docs/pi-logo.png");
    touch(&own, PNG);
    r.pi_package_dir = Some(pkg);
    assert_eq!(discover("pi", &r), Some(pixmap), "data dirs come first");
    fs::remove_file(dir.join("share/pixmaps/pi.png")).expect("rm");
    assert_eq!(discover("pi", &r), Some(own), "PI_PACKAGE_DIR");
    // Other files in the package are not logos.
    assert_eq!(discover("unknown-agent", &r), None);
}

#[test]
fn the_config_overrides_and_fills_in() {
    let dir = scratch("config");
    let r = roots(&dir);
    let cfg_path = dir.join("cfg/config.yaml");
    let found = dir.join("share/icons/hicolor/128x128/apps/claude-desktop.png");
    touch(&found, PNG);
    let mut c = AgentsConfig::default();

    let l = find("claude", &c, &cfg_path, &r).expect("install");
    assert_eq!((l.path.clone(), l.origin), (found, Origin::Install));

    // Relative to the config file, and it wins over the install.
    touch(&dir.join("cfg/logos/claude.svg"), SVG.as_bytes());
    c.claude.logo = Some("logos/claude.svg".to_owned());
    let l = find("claude", &c, &cfg_path, &r).expect("config");
    assert_eq!(l.path, dir.join("cfg/logos/claude.svg"));
    assert_eq!((l.format, l.origin), (Format::Svg, Origin::Config));

    // Fills in where the install has none.
    assert_eq!(
        find("opencode", &c, &cfg_path, &r),
        Err(LogoError::NotFound("opencode".to_owned()))
    );
    touch(&dir.join("cfg/oc.PNG"), PNG);
    c.opencode.logo = Some("oc.PNG".to_owned());
    let l = find("opencode", &c, &cfg_path, &r).expect("config");
    assert_eq!((l.format, l.origin), (Format::Png, Origin::Config));

    // A configured file that is missing or not an image is an error, not a fallback.
    c.pi.logo = Some("nope.svg".to_owned());
    let e = find("pi", &c, &cfg_path, &r).expect_err("missing");
    assert!(matches!(e, LogoError::Missing { .. }), "{e}");
    assert!(e.to_string().starts_with("agents.pi.logo: "), "{e}");
    c.pi.logo = Some("logo.ico".to_owned());
    let e = find("pi", &c, &cfg_path, &r).expect_err("ico");
    assert!(e.to_string().ends_with("not a .png, .svg or .icns"), "{e}");
}

#[test]
fn cache_key_changes_with_path_mtime_size_and_pixels() {
    let p = Path::new("/path/to/logo.svg");
    let k = cache_key(p, 1, 2, (20, 20));
    assert_eq!(k, cache_key(p, 1, 2, (20, 20)), "stable");
    assert!(k.ends_with("-20x20"), "{k}");
    assert_eq!(k.len(), 16 + "-20x20".len());
    let others = [
        cache_key(Path::new("/path/to/other.svg"), 1, 2, (20, 20)),
        cache_key(p, 3, 2, (20, 20)),
        cache_key(p, 1, 4, (20, 20)),
        cache_key(p, 1, 2, (32, 32)),
        cache_key(p, 1, 2, (20, 21)),
    ];
    for o in &others {
        assert_ne!(&k, o);
    }
    // Pinned, so a change to the hash (which would orphan every cache) shows up.
    assert_eq!(k, "03a0f65e01311a37-20x20");
}

fn png_size(png: &[u8]) -> (u32, u32) {
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let be = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().expect("4 bytes"));
    (be(16), be(20))
}

#[test]
fn svg_is_rasterized_once_to_the_slot_and_cached() {
    let dir = scratch("raster");
    let svg = dir.join("logo.svg");
    touch(&svg, SVG.as_bytes());
    let logo = Logo {
        agent: "hermes".to_owned(),
        path: svg.clone(),
        format: Format::Svg,
        origin: Origin::Install,
    };
    let cache = dir.join("cache");
    let png = png_bytes(&logo, (32, 16), Some(&cache)).expect("raster");
    assert_eq!(png_size(&png), (32, 16));
    let files: Vec<_> = fs::read_dir(cache.join("logos"))
        .expect("cache dir")
        .flatten()
        .map(|e| e.path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    // The second call reads the cache: prove it by planting different bytes there.
    fs::write(&files[0], b"\x89PNG\r\n\x1a\ncached").expect("plant");
    let again = png_bytes(&logo, (32, 16), Some(&cache)).expect("cached");
    assert_eq!(again, b"\x89PNG\r\n\x1a\ncached");
    // Another pixel size is another entry.
    let big = png_bytes(&logo, (64, 32), Some(&cache)).expect("raster");
    assert_eq!(png_size(&big), (64, 32));
    // Without a cache dir it still draws.
    assert_eq!(
        png_size(&png_bytes(&logo, (8, 8), None).expect("no cache")),
        (8, 8)
    );
}

#[test]
fn png_is_read_as_is_and_bad_files_are_errors() {
    let dir = scratch("png");
    let p = dir.join("a.png");
    touch(&p, PNG);
    let logo = Logo {
        agent: "pi".to_owned(),
        path: p.clone(),
        format: Format::Png,
        origin: Origin::Config,
    };
    assert_eq!(png_bytes(&logo, (1, 1), None).expect("png"), PNG);
    touch(&p, b"GIF89a");
    assert!(png_bytes(&logo, (1, 1), None).is_err());
    let svg = Logo {
        format: Format::Svg,
        ..logo
    };
    touch(&p, b"<not svg");
    assert!(png_bytes(&svg, (8, 8), None).is_err());
}

#[test]
fn logos_over_one_mib_are_refused() {
    let dir = scratch("big");
    let r = roots(&dir);
    let cfg_path = dir.join("config.yaml");
    let big = dir.join("big.png");
    let mut bytes = PNG.to_vec();
    bytes.resize(usize::try_from(MAX_LOGO_BYTES).expect("fits") + 1, 0);
    touch(&big, &bytes);
    let mut c = AgentsConfig::default();
    c.claude.logo = Some("big.png".to_owned());
    let e = find("claude", &c, &cfg_path, &r).expect_err("too big");
    assert!(
        matches!(e, LogoError::TooBig { len, .. } if len == MAX_LOGO_BYTES + 1),
        "{e}"
    );
    assert!(
        e.to_string().ends_with("over the 1 MiB limit for a logo"),
        "{e}"
    );
    // Exactly the limit is fine, and png_bytes checks too (installs go through it).
    bytes.truncate(usize::try_from(MAX_LOGO_BYTES).expect("fits"));
    touch(&big, &bytes);
    let l = find("claude", &c, &cfg_path, &r).expect("at the limit");
    assert_eq!(
        png_bytes(&l, (1, 1), None).map(|b| b.len()),
        Ok(bytes.len())
    );
    bytes.push(0);
    touch(&big, &bytes);
    assert!(matches!(
        png_bytes(&l, (1, 1), None),
        Err(LogoError::TooBig { .. })
    ));
}

/// A FIFO or a device named like a logo is refused before it is opened: opening a
/// FIFO blocks, and `/dev/zero` never ends.
#[cfg(unix)]
#[test]
fn non_regular_files_are_refused_without_blocking() {
    let dir = scratch("special");
    let r = roots(&dir);
    let cfg_path = dir.join("config.yaml");
    let mut c = AgentsConfig::default();

    let zero = dir.join("zero.png");
    std::os::unix::fs::symlink("/dev/zero", &zero).expect("symlink");
    c.claude.logo = Some("zero.png".to_owned());
    let e = find("claude", &c, &cfg_path, &r).expect_err("device");
    assert!(e.to_string().ends_with("not a regular file"), "{e}");
    let logo = Logo {
        agent: "claude".to_owned(),
        path: zero,
        format: Format::Png,
        origin: Origin::Config,
    };
    assert!(png_bytes(&logo, (1, 1), None).is_err());

    let fifo = dir.join("pipe.svg");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    if made.is_ok_and(|s| s.success()) {
        c.hermes.logo = Some("pipe.svg".to_owned());
        let e = find("hermes", &c, &cfg_path, &r).expect_err("fifo");
        assert!(e.to_string().ends_with("not a regular file"), "{e}");
        let logo = Logo {
            agent: "hermes".to_owned(),
            path: fifo,
            format: Format::Svg,
            origin: Origin::Config,
        };
        assert!(png_bytes(&logo, (8, 8), None).is_err());
    }
}

/// An `.icns` of `entries`: each a 4-byte type and its data, framed as macOS does
/// (a length that counts the 8 header bytes), after the `icns` header.
fn icns(entries: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (kind, data) in entries {
        body.extend_from_slice(*kind);
        body.extend_from_slice(&u32::try_from(data.len() + 8).expect("len").to_be_bytes());
        body.extend_from_slice(data);
    }
    let mut out = b"icns".to_vec();
    out.extend_from_slice(&u32::try_from(body.len() + 8).expect("len").to_be_bytes());
    out.extend(body);
    out
}

#[test]
fn an_icns_gives_its_smallest_png_of_at_least_64px_and_skips_old_entries() {
    let png = |tag: &str| [PNG, tag.as_bytes()].concat();
    let (p32, p128, p512) = (png("32"), png("128"), png("512"));
    let file = icns(&[
        (b"ic04", b"ARGB-old-format"),
        (b"ic09", &p512),
        (b"ic11", &p32),
        (b"ic07", &p128),
    ]);
    assert_eq!(
        icns_png(&file),
        Some(p128.as_slice()),
        "128 is the smallest >= 64"
    );
    // Only smaller ones: the largest.
    let small = icns(&[(b"icp4", &png("16")), (b"ic11", &p32)]);
    assert_eq!(icns_png(&small), Some(p32.as_slice()));
    // No PNG, or not an icns at all.
    assert_eq!(icns_png(&icns(&[(b"ic04", b"ARGB")])), None);
    assert_eq!(icns_png(PNG), None);
    // A length running past the end stops the walk, not a panic.
    let mut cut = icns(&[(b"ic07", &p128)]);
    cut.truncate(cut.len() - 3);
    assert_eq!(icns_png(&cut), None);
}

#[test]
fn a_mac_app_bundle_gives_the_icon_its_info_plist_names_else_its_first_icns() {
    let dir = scratch("bundle");
    let r = roots(&dir);
    let res = dir.join("Applications/Claude.app/Contents/Resources");
    touch(&res.join("aaa.icns"), &icns(&[(b"ic07", PNG)]));
    touch(&res.join("electron.icns"), &icns(&[(b"ic07", PNG)]));
    touch(
        &dir.join("Applications/Claude.app/Contents/Info.plist"),
        b"<plist><dict>\n\t<key>CFBundleIconFile</key>\n\t<string>electron</string>\n</dict></plist>",
    );
    assert_eq!(discover("claude", &r), Some(res.join("electron.icns")));
    // No icon named: the first .icns in Resources.
    touch(
        &dir.join("Applications/Claude.app/Contents/Info.plist"),
        b"<plist/>",
    );
    assert_eq!(discover("claude", &r), Some(res.join("aaa.icns")));
    // An agent with no app, or no bundle installed: nothing.
    assert_eq!(discover("pi", &r), None);
    // What the install has elsewhere comes first: the bundle is the last place.
    let apps = dir.join("share/icons/hicolor/scalable/apps");
    touch(&apps.join("claude-desktop.svg"), SVG.as_bytes());
    assert_eq!(
        discover("claude", &r),
        Some(apps.join("claude-desktop.svg"))
    );
}

#[test]
fn an_icns_over_the_logo_limit_still_gives_its_png() {
    let dir = scratch("icns-big");
    // About 1.5 MiB, as an app's icon file is: over the 1 MiB logo limit, under
    // the 8 MiB icns one. The PNG drawn is the small one.
    let filler = vec![0u8; 3 << 19];
    let file = icns(&[(b"ic10", &[PNG, &filler].concat()), (b"ic07", PNG)]);
    assert!(file.len() as u64 > MAX_LOGO_BYTES);
    let path = dir.join("app.icns");
    touch(&path, &file);
    let logo = Logo {
        agent: "claude".to_owned(),
        path: path.clone(),
        format: Format::Icns,
        origin: Origin::Install,
    };
    assert_eq!(png_bytes(&logo, (32, 16), None).expect("png"), PNG);
    // Over the icns limit: refused before it is read.
    touch(
        &path,
        &vec![0u8; usize::try_from(MAX_ICNS_BYTES).expect("size") + 1],
    );
    let e = png_bytes(&logo, (32, 16), None).expect_err("too big");
    assert!(
        e.to_string().ends_with("over the 8 MiB limit for a logo"),
        "{e}"
    );
}
