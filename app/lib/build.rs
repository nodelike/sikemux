use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;

/// Why the build stopped, printed as is so a shader's error keeps its lines.
struct Failed(String);

impl std::fmt::Debug for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

type Result<T = ()> = std::result::Result<T, Failed>;

fn failed(what: impl std::fmt::Display) -> impl FnOnce(std::io::Error) -> Failed {
    move |error| Failed(format!("{what}: {error}"))
}

fn read(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    std::fs::read_to_string(path).map_err(failed(path.display()))
}

fn out_dir() -> Result<std::path::PathBuf> {
    std::env::var("OUT_DIR")
        .map(Into::into)
        .map_err(|error| Failed(format!("OUT_DIR: {error}")))
}

fn main() -> Result {
    faces()?;
    file_icons()?;
    fonts()?;
    shaders()?;
    strings()
}

/// The languages the app speaks besides English, as the catalog tags them, each named in itself.
/// A language goes here once its translation has been reviewed.
const LANGUAGES: [(&str, &str); 8] = [
    ("es", "Español"),
    ("zh-Hans", "简体中文"),
    ("de", "Deutsch"),
    ("fr", "Français"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("ru", "Русский"),
    ("pt-BR", "Português (Brasil)"),
];

/// Turns the per-locale JSON files into one NUL-separated byte table (English sorted, then each
/// language in the same order) so the binary carries no per-string pointer relocations.
fn strings() -> Result {
    let mut catalogs: Vec<(&str, &str, BTreeMap<String, String>)> =
        Vec::with_capacity(LANGUAGES.len());
    let mut keys = BTreeSet::new();
    for (code, name) in LANGUAGES {
        let path = format!("../locales/{code}.json");
        println!("cargo:rerun-if-changed={path}");
        let entries: BTreeMap<String, String> = serde_json::from_str(&read(&path)?)
            .map_err(|error| Failed(format!("{path} is not a string map: {error}")))?;
        for (key, value) in &entries {
            if key.contains('\0') {
                return Err(Failed(format!("{path} key contains NUL: {key:?}")));
            }
            if value.contains('\0') {
                return Err(Failed(format!(
                    "{code} translation contains NUL for {key:?}"
                )));
            }
            if !value.is_empty() {
                keys.insert(key.clone());
            }
        }
        catalogs.push((code, name, entries));
    }
    let english: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut packed = Vec::with_capacity(english.len() * 64);
    for key in &english {
        packed.extend_from_slice(key.as_bytes());
        packed.push(0);
    }
    let mut langs = String::from("pub static LANGUAGES: &[Language] = &[\n");
    for (code, name, entries) in &catalogs {
        for key in &english {
            if let Some(word) = entries.get(*key).filter(|word| !word.is_empty()) {
                packed.extend_from_slice(word.as_bytes());
            }
            packed.push(0);
        }
        langs.push_str(&format!(
            "    Language {{ code: {code:?}, name: {name:?} }},\n"
        ));
    }
    langs.push_str("];\n");
    let out = out_dir()?;
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 19)
        .map_err(failed("init strings zstd encoder"))?;
    encoder
        .write_all(&packed)
        .map_err(failed("compress strings"))?;
    let compressed = encoder.finish().map_err(failed("finish strings zstd"))?;
    std::fs::write(out.join("strings.bin.zst"), compressed)
        .map_err(failed("write strings.bin.zst"))?;
    let rs = format!(
        "const ENGLISH_COUNT: usize = {};\nstatic STRINGS: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/strings.bin.zst\"));\n\n{langs}",
        english.len()
    );
    std::fs::write(out.join("strings.rs"), rs).map_err(failed("write strings.rs"))
}

const BUNDLED_FONTS: [&str; 10] = [
    "../../helpers/notch/Fonts/Figtree_400Regular.ttf",
    "../../helpers/notch/Fonts/Figtree_500Medium.ttf",
    "../../helpers/notch/Fonts/Figtree_600SemiBold.ttf",
    "../../shared/fonts/Figtree_400Regular_Italic.ttf",
    "../assets/fonts/Figtree_600SemiBold_Italic.ttf",
    "../assets/fonts/JetBrainsMonoNerdFontMono-Regular-Base.ttf",
    "../assets/fonts/JetBrainsMonoNerdFontMono-Bold-Base.ttf",
    "../assets/fonts/JetBrainsMonoNerdFontMono-Italic-Base.ttf",
    "../assets/fonts/JetBrainsMonoNerdFontMono-BoldItalic-Base.ttf",
    "../assets/fonts/JetBrainsMonoNerdFontMono-Regular-Icons.ttf",
];

fn fonts() -> Result {
    let mut raw = Vec::with_capacity(2_800_000);
    for path in BUNDLED_FONTS {
        println!("cargo:rerun-if-changed={path}");
        let bytes = std::fs::read(path).map_err(failed(path))?;
        let len =
            u32::try_from(bytes.len()).map_err(|_| Failed(format!("font too large: {path}")))?;
        raw.extend_from_slice(&len.to_le_bytes());
        raw.extend_from_slice(&bytes);
    }
    let out = out_dir()?.join("fonts.bin.zst");
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 19)
        .map_err(failed("init fonts zstd encoder"))?;
    encoder.write_all(&raw).map_err(failed("compress fonts"))?;
    let compressed = encoder.finish().map_err(failed("finish fonts zstd"))?;
    std::fs::write(out, compressed).map_err(failed("write fonts.bin.zst"))
}

fn faces() -> Result {
    println!("cargo:rerun-if-changed=../assets/faces");
    let mut shapes = Vec::new();
    for entry in std::fs::read_dir("../assets/faces").map_err(failed("../assets/faces"))? {
        let name = entry
            .map_err(failed("a face file"))?
            .file_name()
            .into_string()
            .map_err(|name| Failed(format!("{name:?} is not a file name")))?;
        if name.ends_with(".json.gz") {
            shapes.push(name);
        }
    }
    shapes.sort();
    let mut raw = Vec::new();
    for file in &shapes {
        let shape = file.trim_end_matches(".json.gz");
        let path = format!("../assets/faces/{file}");
        println!("cargo:rerun-if-changed={path}");
        let compressed = std::fs::read(&path).map_err(failed(&path))?;
        let mut json = Vec::new();
        flate2::read::GzDecoder::new(compressed.as_slice())
            .read_to_end(&mut json)
            .map_err(failed(&path))?;
        let name_len = u32::try_from(shape.len())
            .map_err(|_| Failed(format!("face name too long: {shape}")))?;
        let json_len = u32::try_from(json.len())
            .map_err(|_| Failed(format!("face json too long: {shape}")))?;
        raw.extend_from_slice(&name_len.to_le_bytes());
        raw.extend_from_slice(shape.as_bytes());
        raw.extend_from_slice(&json_len.to_le_bytes());
        raw.extend_from_slice(&json);
    }
    let out = out_dir()?.join("faces.bin.zst");
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 19)
        .map_err(failed("init faces zstd encoder"))?;
    encoder.write_all(&raw).map_err(failed("compress faces"))?;
    let compressed = encoder.finish().map_err(failed("finish faces zstd"))?;
    std::fs::write(out, compressed).map_err(failed("write faces.bin.zst"))
}

fn file_icons() -> Result {
    let path = "../assets/file-icons.json.gz";
    println!("cargo:rerun-if-changed={path}");
    let compressed = std::fs::read(path).map_err(failed(path))?;
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(compressed.as_slice())
        .read_to_end(&mut raw)
        .map_err(failed(path))?;
    let out = out_dir()?.join("file-icons.json.zst");
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 19)
        .map_err(failed("init file-icons zstd encoder"))?;
    encoder
        .write_all(&raw)
        .map_err(failed("compress file-icons"))?;
    let zstd_bytes = encoder.finish().map_err(failed("finish file-icons zstd"))?;
    std::fs::write(out, zstd_bytes).map_err(failed("write file-icons.json.zst"))
}

/// Puts the shared code and the backdrop kinds, which the phones draw too, in front of each
/// shader in `assets/shaders`, and translates the whole to Metal Shading Language for the
/// Mac's renderer, with the bindings GPUI hands an app shader at the buffers it sets.
fn shaders() -> Result {
    use naga::back::msl;

    println!("cargo:rerun-if-changed=../assets/shaders");
    let out = out_dir()?.join("shaders");
    std::fs::create_dir_all(&out).map_err(failed("create the shaders folder"))?;
    let at = |group, binding, target| (naga::ResourceBinding { group, binding }, target);
    let resources = msl::EntryPointResources {
        resources: [
            at(
                0,
                0,
                msl::BindTarget {
                    buffer: Some(0),
                    ..Default::default()
                },
            ),
            at(
                1,
                0,
                msl::BindTarget {
                    buffer: Some(1),
                    ..Default::default()
                },
            ),
            at(
                2,
                0,
                msl::BindTarget {
                    texture: Some(0),
                    ..Default::default()
                },
            ),
            at(
                2,
                1,
                msl::BindTarget {
                    sampler: Some(msl::BindSamplerTarget::Inline(0)),
                    ..Default::default()
                },
            ),
        ]
        .into_iter()
        .collect(),
        sizes_buffer: Some(2),
        ..Default::default()
    };
    let linear = msl::sampler::InlineSampler {
        coord: msl::sampler::Coord::Normalized,
        address: [msl::sampler::Address::ClampToEdge; 3],
        border_color: msl::sampler::BorderColor::TransparentBlack,
        mag_filter: msl::sampler::Filter::Linear,
        min_filter: msl::sampler::Filter::Linear,
        mip_filter: None,
        lod_clamp: None,
        max_anisotropy: None,
        compare_func: msl::sampler::CompareFunc::Never,
    };
    let options = msl::Options {
        lang_version: (2, 0),
        per_entry_point_map: ["vs_main", "fs_main"]
            .map(|entry| (entry.to_owned(), resources.clone()))
            .into_iter()
            .collect(),
        inline_samplers: vec![linear],
        fake_missing_bindings: false,
        ..Default::default()
    };
    let mut kinds = Vec::new();
    for entry in
        std::fs::read_dir("../assets/shaders/kinds").map_err(failed("../assets/shaders/kinds"))?
    {
        let path = entry.map_err(failed("a kind's file"))?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "wgsl")
        {
            kinds.push(path);
        }
    }
    kinds.sort();
    let mut shared = read("../assets/shaders/dither.wgsl")?;
    for kind in &kinds {
        shared = shared + "\n" + &read(kind)?;
    }
    shared += "\n";
    for entry in std::fs::read_dir("../assets/shaders").map_err(failed("../assets/shaders"))? {
        let path = entry.map_err(failed("a shader file"))?.path();
        if path.extension().is_none_or(|extension| extension != "wgsl")
            || path.file_stem().is_some_and(|stem| stem == "dither")
        {
            continue;
        }
        let body = read(&path)?;
        let source = if body.contains("@vertex") {
            body
        } else {
            shared.clone() + &body
        };
        let shown = path.display().to_string();
        let module = naga::front::wgsl::parse_str(&source)
            .map_err(|error| Failed(error.emit_to_string_with_path(&source, &shown)))?;
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .map_err(|error| Failed(error.emit_to_string_with_path(&source, &shown)))?;
        let (metal, translated) =
            msl::write_string(&module, &info, &options, &msl::PipelineOptions::default())
                .map_err(|error| Failed(format!("{shown}: {error}")))?;
        for name in translated.entry_point_names {
            let name = name.map_err(|error| Failed(format!("{shown}: {error}")))?;
            if name != "vs_main" && name != "fs_main" {
                return Err(Failed(format!(
                    "{shown}: entry point {name} is neither vs_main nor fs_main"
                )));
            }
        }
        let Some(stem) = path.file_stem() else {
            return Err(Failed(format!("{shown} has no name")));
        };
        let name = out.join(stem);
        std::fs::write(name.with_extension("wgsl"), &source).map_err(failed("write a shader"))?;
        std::fs::write(name.with_extension("metal"), metal).map_err(failed("write a shader"))?;
    }
    Ok(())
}
