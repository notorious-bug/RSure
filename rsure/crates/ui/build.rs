//! Asset build step: compiles Sure's Tailwind CSS with the standalone CLI, fingerprints every
//! static file like Propshaft does (`name-<first 8 hex of SHA1>.ext`), generates the import map
//! from the `static/js` tree and emits `assets_gen.rs`, which embeds all of it in the binary.

use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use sha1::Sha1;
use sha2::{Digest, Sha256};

const TAILWIND_VERSION: &str = "4.1.8";

/// (release asset name, SHA-256) from the v4.1.8 release's sha256sums.txt.
const TAILWIND_BINARIES: &[(&str, &str)] = &[
    (
        "tailwindcss-linux-arm64",
        "28a77d1e59b0e45b41683c1e3947621fdfe73f6895b05db7c34f63f3f4898e8d",
    ),
    (
        "tailwindcss-linux-x64",
        "8f84ce810bdff225e599781d1e2daa82b4282229021c867a71b419f59f9aa836",
    ),
    (
        "tailwindcss-macos-arm64",
        "19e52791d356dd59db68274ae36a5879bab0ce9dac23cc7b0f19fc7b7c1d37a2",
    ),
    (
        "tailwindcss-macos-x64",
        "4a6cb260d75c4bdca0724fbcc3b23a5adb52715ad6d78595463c86128ca1c329",
    ),
    (
        "tailwindcss-windows-x64.exe",
        "c9117f6f8d9d9f8bf06f4575c505519f0484577d65c96f14b3c2fa61248bf11e",
    ),
];

/// Vendored libraries pinned by Sure's `config/importmap.rb`, as (specifier, file in `static/vendor`
/// or `static/js`). Specifiers that are a plain file name (`d3-axis` -> `d3-axis.js`) are listed in
/// `PLAIN_VENDOR_PINS`.
const VENDOR_PINS: &[(&str, &str)] = &[
    ("@hotwired/turbo-rails", "turbo.min.js"),
    ("@hotwired/stimulus", "stimulus.min.js"),
    ("@hotwired/stimulus-loading", "stimulus-loading.js"),
    ("@github/hotkey", "@github--hotkey.js"),
    ("@simonwep/pickr", "@simonwep--pickr.js"),
    ("d3-array", "shims/d3-array-default.js"),
    ("d3-shape", "shims/d3-shape-default.js"),
    ("@floating-ui/dom", "@floating-ui--dom.js"),
    ("@floating-ui/core", "@floating-ui--core.js"),
    ("@floating-ui/utils", "@floating-ui--utils.js"),
    ("@floating-ui/utils/dom", "@floating-ui--utils--dom.js"),
    ("d3-array-src", "d3-array.js"),
    ("d3-shape-src", "d3-shape.js"),
    // hotwire_combobox's own pin
    (
        "controllers/hw_combobox_controller",
        "hotwire_combobox.esm.js",
    ),
];

const PLAIN_VENDOR_PINS: &[&str] = &[
    "d3",
    "d3-axis",
    "d3-brush",
    "d3-chord",
    "d3-color",
    "d3-contour",
    "d3-delaunay",
    "d3-dispatch",
    "d3-drag",
    "d3-dsv",
    "d3-ease",
    "d3-fetch",
    "d3-force",
    "d3-format",
    "d3-geo",
    "d3-hierarchy",
    "d3-interpolate",
    "d3-path",
    "d3-polygon",
    "d3-quadtree",
    "d3-random",
    "d3-scale",
    "d3-scale-chromatic",
    "d3-selection",
    "d3-time",
    "d3-time-format",
    "d3-timer",
    "d3-transition",
    "d3-zoom",
    "delaunator",
    "internmap",
    "robust-predicates",
    "d3-sankey",
];

/// Pinned with `preload: true` in Sure.
const PRELOAD: &[&str] = &["@hotwired/turbo-rails"];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.parent().unwrap().parent().unwrap().to_path_buf();
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let statics = root.join("static");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", statics.display());
    println!("cargo:rerun-if-env-changed=TAILWINDCSS_BIN");
    println!("cargo:rerun-if-env-changed=PROFILE");
    for entry in fs::read_dir(root.join("crates")).unwrap().flatten() {
        println!(
            "cargo:rerun-if-changed={}",
            entry.path().join("templates").display()
        );
    }
    println!("cargo:rerun-if-changed={}", manifest.join("src").display());

    // logical path -> source file
    let mut assets: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (dir, prefix) in [("fonts", ""), ("images", ""), ("vendor", "")] {
        for file in files_under(&statics.join(dir)) {
            assets.insert(logical(&statics.join(dir), &file, prefix), file);
        }
    }
    for file in files_under(&statics.join("js")) {
        if let Some(key) = js_logical_path(&statics.join("js"), &file) {
            assets.insert(key, file);
        }
    }

    let mut digests: BTreeMap<String, String> = assets
        .iter()
        .map(|(k, f)| (k.clone(), digest(&fs::read(f).unwrap())))
        .collect();

    // Stylesheet: Tailwind over Sure's sources, then fonts rewritten to fingerprinted URLs.
    let css = rewrite_urls(&compile_tailwind(&manifest, &root, &out_dir), &digests);
    let css_path = out_dir.join("tailwind.css");
    fs::write(&css_path, &css).unwrap();
    digests.insert("tailwind.css".into(), digest(css.as_bytes()));
    assets.insert("tailwind.css".into(), css_path);

    // Import map
    let mut imports: BTreeMap<String, String> = BTreeMap::new();
    for logical in assets.keys() {
        if !(logical.ends_with(".js") || logical.ends_with(".mjs")) {
            continue;
        }
        let url = asset_url(logical, &digests[logical]);
        let is_js_tree =
            statics.join("js").exists() && assets[logical].starts_with(statics.join("js"));
        if is_js_tree {
            let key = logical.rsplit_once('.').unwrap().0.to_string();
            if key == "controllers/index" {
                imports.insert("controllers".into(), url.clone());
            }
            imports.insert(key, url);
        }
    }
    for (spec, file) in VENDOR_PINS {
        let url = asset_url(
            file,
            digests
                .get(*file)
                .unwrap_or_else(|| panic!("missing vendor file {file}")),
        );
        imports.insert((*spec).to_string(), url);
    }
    for spec in PLAIN_VENDOR_PINS {
        let file = format!("{spec}.js");
        let url = asset_url(
            &file,
            digests
                .get(&file)
                .unwrap_or_else(|| panic!("missing vendor file {file}")),
        );
        imports.insert((*spec).to_string(), url);
    }
    let preload: Vec<String> = PRELOAD.iter().map(|s| imports[*s].clone()).collect();

    let mut importmap = String::from("{\"imports\":{");
    for (i, (k, v)) in imports.iter().enumerate() {
        if i > 0 {
            importmap.push(',');
        }
        write!(importmap, "{}:{}", json_str(k), json_str(v)).unwrap();
    }
    importmap.push_str("}}");

    let mut gen_rs = String::new();
    gen_rs.push_str("pub static ASSETS: &[Asset] = &[\n");
    for (logical, file) in &assets {
        writeln!(
            gen_rs,
            "    Asset {{ logical: {:?}, digest: {:?}, content_type: {:?}, bytes: include_bytes!({:?}) }},",
            logical,
            digests[logical],
            content_type(logical),
            file.to_string_lossy().replace('\\', "/"),
        )
        .unwrap();
    }
    gen_rs.push_str("];\n");
    writeln!(gen_rs, "pub static IMPORTMAP_JSON: &str = {importmap:?};").unwrap();
    writeln!(gen_rs, "pub static PRELOAD_URLS: &[&str] = &{preload:?};").unwrap();
    fs::write(out_dir.join("assets_gen.rs"), gen_rs).unwrap();
}

fn json_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn asset_url(logical: &str, digest: &str) -> String {
    format!("/assets/{}", fingerprinted(logical, digest))
}

fn fingerprinted(logical: &str, digest: &str) -> String {
    let (dir, name) = match logical.rfind('/') {
        Some(i) => (&logical[..=i], &logical[i + 1..]),
        None => ("", logical),
    };
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{dir}{}-{digest}{}", &name[..i], &name[i..]),
        _ => format!("{dir}{name}-{digest}"),
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn content_type(logical: &str) -> &'static str {
    match logical.rsplit('.').next().unwrap_or("") {
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "woff2" => "font/woff2",
        "png" => "image/png",
        "jpeg" | "jpg" => "image/jpeg",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files_under(&path));
        } else if path.file_name().is_some_and(|n| n != ".gitkeep") {
            out.push(path);
        }
    }
    out.sort();
    out
}

fn logical(base: &Path, file: &Path, prefix: &str) -> String {
    let rel = file
        .strip_prefix(base)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    format!("{prefix}{rel}")
}

/// Where a file of the `static/js` tree appears in the asset namespace and the import map.
/// `controllers/<feature>/x_controller.js` is pinned as `controllers/x_controller` and
/// `controllers/<feature>/utils/x.js` as `utils/x`, so features add files without a shared index.
fn js_logical_path(js_root: &Path, file: &Path) -> Option<String> {
    let rel = logical(js_root, file, "");
    let mut parts: Vec<&str> = rel.split('/').collect();
    if parts[0] == "controllers" && parts.len() > 2 {
        parts.remove(1);
        if parts.get(1) == Some(&"utils") {
            parts.remove(0);
        }
    }
    Some(parts.join("/"))
}

fn compile_tailwind(manifest: &Path, root: &Path, out_dir: &Path) -> String {
    let bin = tailwind_binary(manifest);
    let base = out_dir.join("tailwind_base");
    fs::create_dir_all(&base).unwrap();
    let slash = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let root_s = slash(root);
    // Sources come only from the explicit @source lines. The CLI's automatic detection starts at
    // the working directory, which is an empty folder.
    let wrapper = format!(
        "@import \"{root_s}/static/css/application.css\";\n\
         @source \"{root_s}/crates/**/templates/**/*\";\n\
         @source \"{root_s}/crates/ui/src/**/*.rs\";\n\
         @source \"{root_s}/static/js/**/*\";\n"
    );
    let wrapper_path = out_dir.join("tailwind_input.css");
    fs::write(&wrapper_path, wrapper).unwrap();
    let output = out_dir.join("tailwind_raw.css");

    let mut cmd = Command::new(&bin);
    cmd.current_dir(&base)
        .arg("-i")
        .arg(&wrapper_path)
        .arg("-o")
        .arg(&output);
    if env::var("PROFILE").is_ok_and(|p| p == "release") {
        cmd.arg("--minify");
    }
    let result = cmd
        .output()
        .unwrap_or_else(|e| panic!("cannot run {}: {e}", bin.display()));
    if !result.status.success() {
        panic!(
            "tailwindcss failed:\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::read_to_string(&output).unwrap()
}

fn tailwind_binary(manifest: &Path) -> PathBuf {
    if let Ok(path) = env::var("TAILWINDCSS_BIN") {
        return PathBuf::from(path);
    }
    let name = if cfg!(target_os = "windows") {
        "tailwindcss-windows-x64.exe"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "tailwindcss-macos-arm64"
        } else {
            "tailwindcss-macos-x64"
        }
    } else if cfg!(target_arch = "aarch64") {
        "tailwindcss-linux-arm64"
    } else {
        "tailwindcss-linux-x64"
    };
    let expected = TAILWIND_BINARIES
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap()
        .1;
    let dir = manifest.join(".tools");
    let path = dir.join(format!("tailwindcss-v{TAILWIND_VERSION}-{name}"));
    if path.exists() && sha256_of(&path) == expected {
        return path;
    }
    fs::create_dir_all(&dir).unwrap();
    let partial = dir.join(format!("{name}.partial"));
    let url = format!(
        "https://github.com/tailwindlabs/tailwindcss/releases/download/v{TAILWIND_VERSION}/{name}"
    );
    let status = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", "--output"])
        .arg(&partial)
        .arg(&url)
        .status()
        .expect("curl is needed to download the Tailwind CLI; set TAILWINDCSS_BIN to use your own v4.1.8 binary");
    assert!(status.success(), "downloading {url} failed");
    assert_eq!(sha256_of(&partial), expected, "checksum mismatch for {url}");
    fs::rename(&partial, &path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn sha256_of(path: &Path) -> String {
    Sha256::digest(fs::read(path).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Replaces `url(./geist/X.woff2)` with the fingerprinted asset URL, as Propshaft does for CSS.
fn rewrite_urls(css: &str, digests: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("url(") {
        out.push_str(&rest[..start + 4]);
        rest = &rest[start + 4..];
        let Some(end) = rest.find(')') else { break };
        let raw = &rest[..end];
        let inner = raw.trim().trim_matches(|c| c == '\'' || c == '"');
        match inner
            .strip_prefix("./")
            .and_then(|p| digests.get(p).map(|d| (p, d)))
        {
            Some((path, d)) => write!(out, "\"{}\"", asset_url(path, d)).unwrap(),
            None => out.push_str(raw),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}
