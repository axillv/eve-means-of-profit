//! Item icons and character portraits from CCP's image server, kept under the data folder after
//! the first use. A picture shows once it is on disk; until then a blank square takes its place.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{
    ColorImage, Context, Image, Response, Sense, StrokeKind, TextureHandle, TextureOptions, Ui,
    Vec2, WidgetInfo, WidgetType, vec2,
};
use flate2::read::GzDecoder;
use mop_sde::{Sde, SdeError};

/// The most bytes an icon answer may carry: an icon is a few KiB.
const MAX_BYTES: u64 = 1024 * 1024;
/// The most bytes a SKIN client index answer may carry.
const MAX_INDEX_BYTES: u64 = 32 * 1024 * 1024;
/// The current client build.
const BUILD_URL: &str = "https://binaries.eveonline.com/eveclient_TQ.json";
/// The client build's file list; the build number and `.txt` follow.
const PLATFORM_BASE: &str = "https://binaries.eveonline.com/eveonline_";
/// Where the client's resource indexes are served.
const BINARIES_BASE: &str = "https://binaries.eveonline.com/";
/// Where the client's resource files are served.
const RESOURCES_BASE: &str = "https://resources.eveonline.com/";
/// The client file list line that names the full resource index.
const RESFILEINDEX_NAME: &str = "app:/resfileindex.txt";
/// The client game files of the SKIN material icons.
const SKIN_ICON_PREFIX: &str = "res:/ui/texture/classes/skins/icons/";
/// The game's grey SKIN icon, shown when a SKIN has no material icon.
const SKIN_GREY_ICON: &str = "res:/ui/texture/icons/skin-icon-16.png";
/// The side of a portrait in pixels, one of the sizes the image server offers. The server's own
/// choice is 1024, which looks grainy shrunk into a table row. The size is part of the kept file's
/// name, so a portrait kept at another size is fetched again.
const PORTRAIT_SIZE: u32 = 128;
/// The longest a picture request may take, including connecting and reading the body.
const TIMEOUT: Duration = Duration::from_secs(20);

const LOGIN_URL_WHITE: &str =
    "https://web.ccpgamescdn.com/eveonlineassets/developers/eve-sso-login-white-large.png";
const LOGIN_URL_BLACK: &str =
    "https://web.ccpgamescdn.com/eveonlineassets/developers/eve-sso-login-black-large.png";

/// The icon choice of one item type, from its inventory category and SKIN material.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeIcon {
    /// A blueprint or reaction formula.
    Blueprint,
    /// An ancient relic.
    Relic,
    /// A SKIN, with the icon material id when the game data maps one.
    Skin(Option<u32>),
}

/// The icon kinds of the imported item types, set once when the game data is opened or updated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeIcons {
    kinds: HashMap<u32, TypeIcon>,
}

impl TypeIcons {
    /// Reads the icon kinds of the item types in the game data.
    pub fn from_sde(sde: &Sde) -> Result<Self, SdeError> {
        let materials = sde.skin_materials()?;
        let categories = sde.type_categories()?;
        let mut kinds = HashMap::new();
        for (type_id, category_id) in categories {
            let icon = match category_id {
                9 | 24 => Some(TypeIcon::Blueprint),
                34 => Some(TypeIcon::Relic),
                91 => Some(TypeIcon::Skin(materials.get(&type_id).copied())),
                _ => None,
            };
            if let Some(icon) = icon {
                kinds.insert(type_id, icon);
            }
        }
        Ok(Self { kinds })
    }

    /// Sets one type's icon kind.
    pub fn set(&mut self, type_id: u32, icon: TypeIcon) {
        self.kinds.insert(type_id, icon);
    }

    /// The picture of an item type, from its icon kind.
    pub fn picture(&self, type_id: u32) -> Picture {
        match self.kinds.get(&type_id) {
            Some(TypeIcon::Blueprint) => Picture::Blueprint(type_id),
            Some(TypeIcon::Relic) => Picture::Relic(type_id),
            Some(TypeIcon::Skin(Some(material))) => Picture::Skin(*material),
            Some(TypeIcon::Skin(None)) => Picture::SkinGrey,
            None => Picture::Type(type_id),
        }
    }
}

/// A picture on the image server: an item type's icon, a character's portrait, or CCP's login button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Picture {
    Type(u32),
    Blueprint(u32),
    Relic(u32),
    /// A SKIN's material icon, named by the material id.
    Skin(u32),
    /// The grey SKIN icon, shown when a SKIN has no material icon.
    SkinGrey,
    Character(u64),
    /// CCP's "LOG IN with EVE Online" button, white for the dark theme and black for a light one.
    Login {
        dark: bool,
    },
}

impl Picture {
    /// The fixed image server address of the picture. SKIN icons have none: their address is read
    /// from the game client's resource index when they are fetched.
    pub fn url(self) -> Option<String> {
        match self {
            Self::Type(id) => Some(format!("https://images.evetech.net/types/{id}/icon")),
            Self::Blueprint(id) => Some(format!("https://images.evetech.net/types/{id}/bp")),
            Self::Relic(id) => Some(format!("https://images.evetech.net/types/{id}/relic")),
            Self::Character(id) => Some(format!(
                "https://images.evetech.net/characters/{id}/portrait?size={PORTRAIT_SIZE}"
            )),
            Self::Login { dark: true } => Some(LOGIN_URL_WHITE.to_owned()),
            Self::Login { dark: false } => Some(LOGIN_URL_BLACK.to_owned()),
            Self::Skin(_) | Self::SkinGrey => None,
        }
    }

    /// The name the picture is kept under. A portrait file named `.png` may hold JPEG bytes;
    /// `load_from_memory` goes by content.
    pub fn file_name(self) -> String {
        match self {
            Self::Type(id) => format!("types-{id}-icon.png"),
            Self::Blueprint(id) => format!("types-{id}-bp.png"),
            Self::Relic(id) => format!("types-{id}-relic.png"),
            Self::Skin(material) => format!("skins-{material}.png"),
            Self::SkinGrey => "skins-grey.png".to_owned(),
            Self::Character(id) => format!("characters-{id}-portrait-{PORTRAIT_SIZE}.png"),
            Self::Login { dark: true } => "login-white-large.png".to_owned(),
            Self::Login { dark: false } => "login-black-large.png".to_owned(),
        }
    }

    /// The label a screen reader reads for the picture, if it is a button.
    pub fn alt_text(self) -> Option<&'static str> {
        match self {
            Self::Login { .. } => Some("LOG IN with EVE Online"),
            Self::Type(_)
            | Self::Blueprint(_)
            | Self::Relic(_)
            | Self::Skin(_)
            | Self::SkinGrey
            | Self::Character(_) => None,
        }
    }
}

/// The path `picture` is kept at inside `dir`.
pub fn cache_path(dir: impl AsRef<Path>, picture: Picture) -> PathBuf {
    dir.as_ref().join(picture.file_name())
}

/// Reads a kept picture. A missing file, an answer that is not an image, or a picture with no width
/// or height is no picture.
pub fn cached(path: &Path) -> Option<ColorImage> {
    let bytes = fs::read(path).ok()?;
    let image = image::load_from_memory(&bytes).ok()?.into_rgba8();
    let width = usize::try_from(image.width()).ok()?;
    let height = usize::try_from(image.height()).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(ColorImage::from_rgba_unmultiplied(
        [width, height],
        image.as_raw(),
    ))
}

/// Keeps `bytes` at `path`, but only when they are a picture. The write goes to a temporary file
/// first, so a failed write leaves no picture behind.
pub fn keep(path: &Path, bytes: &[u8]) -> bool {
    if image::load_from_memory(bytes).is_err() {
        return false;
    }
    let temporary = temporary(path);
    if fs::write(&temporary, bytes).is_err() {
        remove(&temporary);
        return false;
    }
    if fs::rename(&temporary, path).is_err() {
        remove(&temporary);
        return false;
    }
    true
}

/// The temporary file beside `path` that a kept picture is written to first.
fn temporary(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Removes `path` when it is there, ignoring every failure.
fn remove(path: &Path) {
    fs::remove_file(path).unwrap_or(());
}

/// What the pictures keep between frames: where they are kept, the loaded textures, the requests
/// already running and the pictures that failed this run.
struct State {
    dir: PathBuf,
    textures: HashMap<Picture, TextureHandle>,
    pending: HashSet<Picture>,
    failed: HashSet<Picture>,
    fetch: Arc<dyn Fetch>,
    index: Arc<Mutex<IndexCache>>,
}

/// The client resource index's SKIN icon paths, by resource path.
#[derive(Debug, Clone, Default)]
struct SkinIndex {
    paths: BTreeMap<String, String>,
}

/// The SKIN index cached for this run. A failed index fetch is remembered, so the pictures that
/// need it fail once and are not fetched again.
#[derive(Default)]
struct IndexCache {
    index: Option<Arc<SkinIndex>>,
    failed: bool,
}

fn key() -> egui::Id {
    egui::Id::new("images")
}

fn types_key() -> egui::Id {
    egui::Id::new("image types")
}

fn state(ctx: &Context) -> Option<Arc<Mutex<State>>> {
    ctx.data(|data| data.get_temp::<Arc<Mutex<State>>>(key()))
}

/// Sets the item icon kinds read from the game data. Kept apart from [`init`], so a test that
/// replaces the image folder and fetch keeps the game data's icon kinds.
pub fn set_types(ctx: &Context, types: TypeIcons) {
    ctx.data_mut(|data| {
        data.insert_temp(types_key(), Arc::new(types));
    });
}

/// The item icon kinds set by [`set_types`], if any.
fn types(ctx: &Context) -> Option<Arc<TypeIcons>> {
    ctx.data(|data| data.get_temp::<Arc<TypeIcons>>(types_key()))
}

/// The picture actually drawn for `picture`: an item type resolves through the game data's icon
/// kinds; every other picture is its own.
fn resolve(ctx: &Context, picture: Picture) -> Picture {
    if let Picture::Type(id) = picture {
        types(ctx).map_or(picture, |types| types.picture(id))
    } else {
        picture
    }
}

/// The picture drawn after a failure this run: a SKIN material icon that failed uses the grey
/// SKIN icon, which is kept under its own name so a later run can fetch the material icon again.
fn fallback_picture(state: &State, picture: Picture) -> Picture {
    if matches!(picture, Picture::Skin(_)) && state.failed.contains(&picture) {
        Picture::SkinGrey
    } else {
        picture
    }
}

/// Sets where pictures are kept and how they are fetched, and makes the folder when it can.
/// Called once by [`crate::App::new`].
pub fn init(ctx: &Context, dir: impl Into<PathBuf>, fetch: Arc<dyn Fetch>) {
    let dir = dir.into();
    fs::create_dir_all(&dir).unwrap_or(());
    ctx.data_mut(|data| {
        data.insert_temp(
            key(),
            Arc::new(Mutex::new(State {
                dir,
                textures: HashMap::new(),
                pending: HashSet::new(),
                failed: HashSet::new(),
                fetch,
                index: Arc::new(Mutex::new(IndexCache::default())),
            })),
        );
    });
}

/// Whether the texture of `picture` is loaded in this `ctx`.
pub fn is_loaded(ctx: &Context, picture: Picture) -> bool {
    let picture = resolve(ctx, picture);
    state(ctx).is_some_and(|state| {
        state.lock().is_ok_and(|state| {
            let picture = fallback_picture(&state, picture);
            state.textures.contains_key(&picture)
        })
    })
}

/// Whether a picture fetch is still running in this `ctx`.
pub fn is_fetching(ctx: &Context) -> bool {
    state(ctx).is_some_and(|state| state.lock().is_ok_and(|state| !state.pending.is_empty()))
}

/// Draws `picture` at `size` by `size`: the loaded texture, else the kept file, else a blank square
/// while one thread fetches it. A picture that failed this run is not fetched again.
pub fn show(ui: &mut Ui, picture: Picture, size: f32) -> Response {
    show_at(ui, picture, vec2(size, size), Sense::hover())
}

/// Draws `picture` at exactly `size` with `sense`, like `show`.
pub fn show_at(ui: &mut Ui, picture: Picture, size: Vec2, sense: Sense) -> Response {
    let picture = resolve(ui.ctx(), picture);
    let Some(state) = state(ui.ctx()) else {
        return placeholder(ui, size, sense, picture.alt_text());
    };
    let picture = state
        .lock()
        .map_or(picture, |state| fallback_picture(&state, picture));
    let label = picture.alt_text();
    if let Some(texture) = state
        .lock()
        .ok()
        .and_then(|state| state.textures.get(&picture).cloned())
    {
        return draw_texture(ui, &texture, size, sense, label);
    }
    let Some(path) = state
        .lock()
        .ok()
        .map(|state| state.dir.join(picture.file_name()))
    else {
        return placeholder(ui, size, sense, label);
    };
    if let Some(image) = cached(&path) {
        let texture = ui
            .ctx()
            .load_texture(picture.file_name(), image, TextureOptions::LINEAR);
        if let Ok(mut state) = state.lock() {
            state.textures.insert(picture, texture.clone());
        }
        return draw_texture(ui, &texture, size, sense, label);
    }
    match start_fetch(ui.ctx(), &state, picture, path) {
        FetchStart::Failed => placeholder(ui, size, sense, label),
        FetchStart::Started | FetchStart::Pending => blank(ui, size, sense, label),
    }
}

/// Whether `picture` can be drawn now: its texture is loaded, or its file is kept in the folder
/// `init` was given. When neither, starts the same one-time fetch `show_at` starts (not again while
/// pending or after it failed) and returns false.
pub fn ready(ctx: &Context, picture: Picture) -> bool {
    let picture = resolve(ctx, picture);
    let Some(state) = state(ctx) else {
        return false;
    };
    let picture = state
        .lock()
        .map_or(picture, |state| fallback_picture(&state, picture));
    if state
        .lock()
        .is_ok_and(|state| state.textures.contains_key(&picture))
    {
        return true;
    }
    let Some(path) = state
        .lock()
        .ok()
        .map(|state| state.dir.join(picture.file_name()))
    else {
        return false;
    };
    if cached(&path).is_some() {
        return true;
    }
    start_fetch(ctx, &state, picture, path);
    false
}

/// How starting a fetch for a picture ended.
enum FetchStart {
    /// A thread was started for the picture.
    Started,
    /// A thread is already fetching the picture, or has just kept it: the next frame reads it.
    Pending,
    /// The picture failed this run, or no fetch could be started.
    Failed,
}

/// Starts the one thread that fetches `picture` and keeps it at `path`, unless it is already
/// pending or failed this run. Draws nothing.
fn start_fetch(
    ctx: &Context,
    state: &Arc<Mutex<State>>,
    picture: Picture,
    path: PathBuf,
) -> FetchStart {
    let (fetch, dir, index) = {
        let Ok(mut state) = state.lock() else {
            return FetchStart::Failed;
        };
        if state.failed.contains(&picture) {
            return FetchStart::Failed;
        }
        if state.pending.contains(&picture) {
            return FetchStart::Pending;
        }
        // The caller looked for the file before this lock, and a fetch may have ended since.
        if cached(&path).is_some() {
            ctx.request_repaint();
            return FetchStart::Pending;
        }
        state.pending.insert(picture);
        (
            Arc::clone(&state.fetch),
            state.dir.clone(),
            Arc::clone(&state.index),
        )
    };
    let ctx = ctx.clone();
    let thread_state = Arc::clone(state);
    std::thread::spawn(move || {
        let result = fetch_picture(picture, &dir, fetch.as_ref(), &index);
        if let Ok(mut state) = thread_state.lock() {
            state.pending.remove(&picture);
            match &result {
                Ok(bytes) => {
                    if !keep(&path, bytes) {
                        state.failed.insert(picture);
                    }
                }
                Err(_) => {
                    state.failed.insert(picture);
                }
            }
        }
        ctx.request_repaint();
    });
    FetchStart::Started
}

/// The body of one picture: a fixed image server address, or a SKIN icon from the client's
/// resource index.
fn fetch_picture(
    picture: Picture,
    dir: &Path,
    fetch: &dyn Fetch,
    index: &Arc<Mutex<IndexCache>>,
) -> Result<Vec<u8>, String> {
    if matches!(picture, Picture::Skin(_) | Picture::SkinGrey) {
        return fetch_skin(picture, dir, fetch, index);
    }
    let url = picture
        .url()
        .ok_or_else(|| "the picture has no fixed address".to_owned())?;
    fetch.get(&url)
}

/// Fetches a SKIN material icon or the grey SKIN icon through the client resource index. A
/// material icon that has no line, or cannot be fetched or read, fails; the display then uses the
/// grey SKIN icon, kept under its own name so a later run can fetch the material icon again.
fn fetch_skin(
    picture: Picture,
    dir: &Path,
    fetch: &dyn Fetch,
    cache: &Arc<Mutex<IndexCache>>,
) -> Result<Vec<u8>, String> {
    let index = load_index(cache, dir, fetch)?;
    let res_path = match picture {
        Picture::Skin(material) => format!("{SKIN_ICON_PREFIX}{material}.png"),
        Picture::SkinGrey => SKIN_GREY_ICON.to_owned(),
        Picture::Type(_)
        | Picture::Blueprint(_)
        | Picture::Relic(_)
        | Picture::Character(_)
        | Picture::Login { .. } => return Err("not a SKIN picture".to_owned()),
    };
    fetch_resource_icon(&index, &res_path, fetch)
}

/// The SKIN icon index for this run, fetched from the client server when no saved index for the
/// current build is there. A failure is remembered for the run.
fn load_index(
    cache: &Arc<Mutex<IndexCache>>,
    dir: &Path,
    fetch: &dyn Fetch,
) -> Result<Arc<SkinIndex>, String> {
    let mut cache = cache.lock().map_err(|error| error.to_string())?;
    if let Some(index) = &cache.index {
        return Ok(Arc::clone(index));
    }
    if cache.failed {
        return Err("the SKIN icon index failed earlier".to_owned());
    }
    match read_or_fetch_index(dir, fetch) {
        Ok(index) => {
            let index = Arc::new(index);
            cache.index = Some(Arc::clone(&index));
            Ok(index)
        }
        Err(error) => {
            cache.failed = true;
            Err(error)
        }
    }
}

/// The saved SKIN icon index, or a fresh one from the client servers. The index is fetched again
/// only when the saved one is for another build.
fn read_or_fetch_index(dir: &Path, fetch: &dyn Fetch) -> Result<SkinIndex, String> {
    let mut current = None;
    if let Some((saved_build, saved)) = read_saved_index(dir) {
        match fetch_build(fetch) {
            Ok(build) => {
                if build == saved_build {
                    return Ok(saved);
                }
                current = Some(build);
            }
            Err(_) => return Ok(saved),
        }
    }
    let build = match current {
        Some(build) => build,
        None => fetch_build(fetch)?,
    };
    let platform_url = format!("{PLATFORM_BASE}{build}.txt");
    let platform = fetch.get_limited(&platform_url, MAX_INDEX_BYTES)?;
    let platform_text = String::from_utf8(platform).map_err(|error| error.to_string())?;
    let res_path = resfileindex_path(&platform_text)
        .ok_or_else(|| "the client file list has no resfileindex.txt line".to_owned())?;
    let index_url = format!("{BINARIES_BASE}{res_path}");
    let compressed = fetch.get_limited(&index_url, MAX_INDEX_BYTES)?;
    let unpacked = gunzip_if_needed(compressed)?;
    let text = String::from_utf8(unpacked).map_err(|error| error.to_string())?;
    let index = parse_resfile_index(&text);
    save_index(dir, build, &index)?;
    Ok(index)
}

/// The current build number from the client's build file.
fn fetch_build(fetch: &dyn Fetch) -> Result<u64, String> {
    let body = fetch.get_limited(BUILD_URL, MAX_INDEX_BYTES)?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|error| error.to_string())?;
    let field = value.get("build");
    let build = if let Some(serde_json::Value::String(text)) = field {
        text.parse::<u64>().ok()
    } else if let Some(serde_json::Value::Number(number)) = field {
        number.as_u64()
    } else {
        None
    };
    build.ok_or_else(|| "the client build file has no build number".to_owned())
}

/// The resource index path named by the client file list.
fn resfileindex_path(text: &str) -> Option<String> {
    for line in text.lines() {
        let mut fields = line.split(',');
        let Some(name) = fields.next() else {
            continue;
        };
        if name.trim() != RESFILEINDEX_NAME {
            continue;
        }
        let Some(path) = fields.next() else {
            continue;
        };
        let path = path.trim();
        if !path.is_empty() {
            return Some(path.to_owned());
        }
    }
    None
}

/// The SKIN icon lines of the client resource index, by resource path.
fn parse_resfile_index(text: &str) -> SkinIndex {
    let mut paths = BTreeMap::new();
    for line in text.lines() {
        let mut fields = line.split(',');
        let Some(name) = fields.next() else {
            continue;
        };
        let name = name.trim();
        if !is_skin_index_name(name) {
            continue;
        }
        let Some(cdn_path) = fields.next() else {
            continue;
        };
        let cdn_path = cdn_path.trim();
        if !cdn_path.is_empty() {
            paths.insert(name.to_owned(), cdn_path.to_owned());
        }
    }
    SkinIndex { paths }
}

/// Whether a resource index line names a SKIN material icon or the grey SKIN icon.
fn is_skin_index_name(name: &str) -> bool {
    name == SKIN_GREY_ICON
        || (name.starts_with(SKIN_ICON_PREFIX)
            && name.len() > SKIN_ICON_PREFIX.len()
            && name.ends_with(".png"))
}

/// Reads the saved SKIN icon index with the newest build number, if there is one.
fn read_saved_index(dir: &Path) -> Option<(u64, SkinIndex)> {
    let entries = fs::read_dir(dir).ok()?;
    let mut newest: Option<(u64, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix("skins-index-") else {
            continue;
        };
        let Some(build_text) = rest.strip_suffix(".txt") else {
            continue;
        };
        let Ok(build) = build_text.parse::<u64>() else {
            continue;
        };
        if newest.as_ref().is_none_or(|(best, _)| build > *best) {
            newest = Some((build, entry.path()));
        }
    }
    let (build, path) = newest?;
    let text = fs::read_to_string(&path).ok()?;
    let mut paths = BTreeMap::new();
    for line in text.lines() {
        if let Some((name, cdn_path)) = line.split_once(',') {
            paths.insert(name.to_owned(), cdn_path.to_owned());
        }
    }
    if paths.is_empty() {
        return None;
    }
    Some((build, SkinIndex { paths }))
}

/// Saves the SKIN icon index with the build number and removes older saved indexes.
fn save_index(dir: &Path, build: u64, index: &SkinIndex) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let name = format!("skins-index-{build}.txt");
    let path = dir.join(&name);
    let mut text = String::new();
    for (res_path, cdn_path) in &index.paths {
        text.push_str(res_path);
        text.push(',');
        text.push_str(cdn_path);
        text.push('\n');
    }
    let temporary = temporary(&path);
    fs::write(&temporary, text).map_err(|error| error.to_string())?;
    if fs::rename(&temporary, &path).is_err() {
        remove(&temporary);
        return Err("could not save the SKIN icon index".to_owned());
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let entry_name = entry.file_name();
            let Some(entry_name) = entry_name.to_str() else {
                continue;
            };
            if entry_name.starts_with("skins-index-")
                && entry_name.ends_with(".txt")
                && entry_name != name
            {
                remove(&entry.path());
            }
        }
    }
    Ok(())
}

/// Fetches one resource file named by the index, unpacks it when gzip-wrapped, and checks that it
/// is an image.
fn fetch_resource_icon(
    index: &SkinIndex,
    res_path: &str,
    fetch: &dyn Fetch,
) -> Result<Vec<u8>, String> {
    let cdn_path = index
        .paths
        .get(res_path)
        .ok_or_else(|| format!("the client index has no line for {res_path}"))?;
    let url = format!("{RESOURCES_BASE}{cdn_path}");
    let bytes = fetch.get(&url)?;
    let bytes = gunzip_if_needed(bytes)?;
    if image::load_from_memory(&bytes).is_err() {
        return Err(format!("{res_path} is not an image"));
    }
    Ok(bytes)
}

/// Unpacks gzip-wrapped bytes; plain bytes are returned unchanged.
fn gunzip_if_needed(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return Ok(bytes);
    }
    let mut decoder = GzDecoder::new(bytes.as_slice());
    let mut unpacked = Vec::new();
    decoder
        .read_to_end(&mut unpacked)
        .map_err(|error| error.to_string())?;
    Ok(unpacked)
}

/// Draws a loaded texture at exactly `size`.
fn draw_texture(
    ui: &mut Ui,
    texture: &TextureHandle,
    size: Vec2,
    sense: Sense,
    label: Option<&'static str>,
) -> Response {
    let mut image = Image::new(texture).fit_to_exact_size(size).sense(sense);
    if let Some(label) = label {
        image = image.alt_text(label);
    }
    ui.add(image)
}

/// Allocates the blank rectangle that holds a picture's place while its fetch runs.
fn blank(ui: &mut Ui, size: Vec2, sense: Sense, label: Option<&'static str>) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, sense);
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::ZERO, ui.visuals().faint_bg_color);
    if let Some(label) = label {
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    }
    response
}

/// Allocates and draws the plain placeholder of a picture that has none and is not being fetched:
/// a faint square with an edge and a small mark in the middle.
fn placeholder(ui: &mut Ui, size: Vec2, sense: Sense, label: Option<&'static str>) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let faint = ui.visuals().faint_bg_color;
    let edge = ui.visuals().widgets.noninteractive.bg_stroke;
    let mark = ui.visuals().weak_text_color();
    let enabled = ui.is_enabled();
    let painter = ui.painter();
    painter.rect_filled(rect, egui::CornerRadius::ZERO, faint);
    painter.rect_stroke(
        rect.shrink(0.5),
        egui::CornerRadius::ZERO,
        edge,
        StrokeKind::Inside,
    );
    let side = rect.width().min(rect.height());
    let centre = egui::Rect::from_center_size(rect.center(), vec2(side * 0.2, side * 0.2));
    painter.rect_filled(centre, egui::CornerRadius::same(1), mark);
    if let Some(label) = label {
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    }
    response
}

/// The network side of the pictures, behind a trait so the cache can be tested without a server.
pub trait Fetch: Send + Sync {
    /// The body of a GET, or why it could not be read.
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;

    /// The body of a GET up to `limit` bytes, or why it could not be read. The client resource
    /// index is larger than an icon; a fake that only serves small bodies keeps this default.
    fn get_limited(&self, url: &str, _limit: u64) -> Result<Vec<u8>, String> {
        self.get(url)
    }
}

/// The real client, over HTTPS through `ureq`.
pub struct Ureq {
    agent: ureq::Agent,
}

impl Ureq {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .user_agent(mop_core::user_agent::USER_AGENT)
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// The body of a GET, accepting up to `limit` bytes.
    fn body(&self, url: &str, limit: u64) -> Result<Vec<u8>, String> {
        let mut response = self
            .agent
            .get(url)
            .call()
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("the server answered {status}"));
        }
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|error| error.to_string())
    }
}

impl Default for Ureq {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetch for Ureq {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        self.body(url, MAX_BYTES)
    }

    fn get_limited(&self, url: &str, limit: u64) -> Result<Vec<u8>, String> {
        self.body(url, limit)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use egui::{Context, RawInput, vec2};
    use tempfile::tempdir;

    use super::*;

    /// A solid-colour 16 by 16 picture as PNG.
    fn solid_png(rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(16, 16, image::Rgba(rgba));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("the test picture encodes");
        bytes
    }

    /// A 16 by 16 picture that is red everywhere.
    fn red_png() -> Vec<u8> {
        solid_png([255, 0, 0, 255])
    }

    /// A 16 by 16 picture that is blue everywhere.
    fn blue_png() -> Vec<u8> {
        solid_png([0, 0, 255, 255])
    }

    /// A 16 by 16 picture that is grey everywhere.
    fn grey_png() -> Vec<u8> {
        solid_png([128, 128, 128, 255])
    }

    /// Gzip-wrapped bytes, as the client resource server serves files.
    fn gzip(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).expect("gzip writes");
        encoder.finish().expect("gzip finishes")
    }

    /// A 16 by 16 red picture as JPEG, the format the image server answers portraits in.
    const RED_JPEG: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x48, 0x00, 0x48, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x10, 0x03,
        0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00,
        0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00,
        0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00,
        0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06,
        0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1,
        0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18,
        0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a,
        0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59,
        0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78,
        0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96,
        0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3,
        0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9,
        0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5,
        0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
        0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
        0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00, 0x02, 0x01, 0x02, 0x04, 0x04, 0x03,
        0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00, 0x01, 0x02, 0x03, 0x11, 0x04,
        0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08,
        0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1,
        0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27, 0x28, 0x29,
        0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a,
        0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
        0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
        0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4,
        0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba,
        0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7,
        0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4,
        0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x02, 0x02, 0x02, 0x02,
        0x02, 0x02, 0x03, 0x02, 0x02, 0x03, 0x04, 0x03, 0x03, 0x03, 0x04, 0x05, 0x04, 0x04, 0x04,
        0x04, 0x05, 0x07, 0x05, 0x05, 0x05, 0x05, 0x05, 0x07, 0x08, 0x07, 0x07, 0x07, 0x07, 0x07,
        0x07, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a,
        0x0b, 0x0b, 0x0b, 0x0b, 0x0b, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d,
        0xff, 0xdb, 0x00, 0x43, 0x01, 0x02, 0x02, 0x02, 0x03, 0x03, 0x03, 0x06, 0x03, 0x03, 0x06,
        0x0d, 0x09, 0x07, 0x09, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d,
        0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d,
        0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d,
        0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0xff, 0xdd, 0x00, 0x04, 0x00, 0x01,
        0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xf8,
        0xbe, 0x8a, 0x28, 0xaf, 0xe5, 0x33, 0xfd, 0xfc, 0x3f, 0xff, 0xd9,
    ];

    struct Offline;

    impl Fetch for Offline {
        fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
            Err("offline".to_owned())
        }
    }

    struct JpegFetch;

    impl Fetch for JpegFetch {
        fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
            Ok(RED_JPEG.to_vec())
        }
    }

    #[test]
    fn a_type_picture_has_the_icon_address_and_name() {
        assert_eq!(
            Picture::Type(34).url().as_deref(),
            Some("https://images.evetech.net/types/34/icon")
        );
        assert_eq!(
            cache_path("/d/images", Picture::Type(34)),
            PathBuf::from("/d/images/types-34-icon.png")
        );
    }

    #[test]
    fn a_login_picture_has_the_ccp_address_and_name() {
        let base = "https://web.ccpgamescdn.com/eveonlineassets/developers/";
        assert_eq!(
            Picture::Login { dark: true }.url(),
            Some(format!("{base}eve-sso-login-white-large.png"))
        );
        assert_eq!(
            Picture::Login { dark: false }.url(),
            Some(format!("{base}eve-sso-login-black-large.png"))
        );
        assert_eq!(
            cache_path("/d/images", Picture::Login { dark: true }),
            PathBuf::from("/d/images/login-white-large.png")
        );
        assert!(
            cache_path("/d/images", Picture::Login { dark: false })
                .ends_with("login-black-large.png")
        );
    }

    #[test]
    fn only_the_login_picture_has_alt_text() {
        assert_eq!(
            Picture::Login { dark: true }.alt_text(),
            Some("LOG IN with EVE Online")
        );
        assert_eq!(Picture::Type(34).alt_text(), None);
    }

    #[test]
    fn a_character_picture_has_the_portrait_name() {
        assert_eq!(
            Picture::Character(90_000_001).file_name(),
            "characters-90000001-portrait-128.png"
        );
        assert_eq!(
            Picture::Character(90_000_001).url(),
            Some("https://images.evetech.net/characters/90000001/portrait?size=128".to_owned())
        );
    }

    /// The icon kinds read from the imported game data fixture.
    fn fixture_icons() -> TypeIcons {
        let dir = tempdir().expect("a temporary folder");
        let db = dir.path().join("sde.db");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        mop_sde::import(&fixture, &db).expect("the fixture imports");
        let sde = Sde::open(&db).expect("the fixture opens");
        TypeIcons::from_sde(&sde).expect("the icons read")
    }

    #[test]
    fn item_pictures_follow_the_type_category() {
        let icons = fixture_icons();
        assert_eq!(icons.picture(34), Picture::Type(34));
        assert_eq!(
            icons.picture(34).url().as_deref(),
            Some("https://images.evetech.net/types/34/icon")
        );
        assert_eq!(icons.picture(683), Picture::Blueprint(683));
        assert_eq!(
            icons.picture(683).url().as_deref(),
            Some("https://images.evetech.net/types/683/bp")
        );
        assert_eq!(icons.picture(99_901), Picture::Blueprint(99_901));
        assert_eq!(
            icons.picture(99_901).url().as_deref(),
            Some("https://images.evetech.net/types/99901/bp")
        );
        assert_eq!(icons.picture(99_902), Picture::Relic(99_902));
        assert_eq!(
            icons.picture(99_902).url().as_deref(),
            Some("https://images.evetech.net/types/99902/relic")
        );
        assert_eq!(icons.picture(78_784), Picture::Skin(2555));
        assert_eq!(icons.picture(55_309), Picture::Skin(2515));
        assert_eq!(Picture::Blueprint(683).file_name(), "types-683-bp.png");
        assert_eq!(Picture::Relic(99_902).file_name(), "types-99902-relic.png");
        assert_eq!(Picture::Skin(2555).file_name(), "skins-2555.png");
        assert_eq!(Picture::SkinGrey.file_name(), "skins-grey.png");
    }

    #[test]
    fn a_kept_picture_reads_back_as_rgba() {
        let dir = tempdir().expect("a temporary folder");
        let path = cache_path(dir.path(), Picture::Type(34));
        assert!(keep(&path, &red_png()));
        assert!(path.exists());

        let image = cached(&path).expect("the kept picture");
        assert_eq!((image.width(), image.height()), (16, 16));
        assert_eq!(image.pixels[0].to_array(), [255, 0, 0, 255]);
    }

    #[test]
    fn a_kept_jpeg_portrait_reads_back_as_red() {
        let dir = tempdir().expect("a temporary folder");
        let path = cache_path(dir.path(), Picture::Character(90_000_001));
        assert!(keep(&path, RED_JPEG));
        assert!(path.exists());

        let image = cached(&path).expect("the kept portrait");
        assert_eq!((image.width(), image.height()), (16, 16));
        for pixel in &image.pixels {
            let [r, g, b, a] = pixel.to_array();
            assert!(
                r.abs_diff(255) <= 5 && g <= 5 && b <= 5 && a == 255,
                "the pixel is red: {r}, {g}, {b}, {a}"
            );
        }
    }

    #[test]
    fn a_fetched_jpeg_portrait_loads_its_texture() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        init(&ctx, dir.path(), Arc::new(JpegFetch));
        let portrait = Picture::Character(90_000_001);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            frame(&ctx, |ui| {
                show(ui, portrait, 16.0);
            });
            if is_loaded(&ctx, portrait) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the fetched portrait loads in time"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_missing_file_and_a_text_file_are_no_picture() {
        let dir = tempdir().expect("a temporary folder");
        let missing = cache_path(dir.path(), Picture::Type(34));
        assert!(cached(&missing).is_none());

        let text = cache_path(dir.path(), Picture::Type(99));
        fs::write(&text, b"not a picture").expect("the text file");
        assert!(cached(&text).is_none());
        assert!(!keep(&text, b"not a picture"));
    }

    #[test]
    fn a_failed_keep_leaves_no_file() {
        let dir = tempdir().expect("a temporary folder");
        let path = cache_path(dir.path(), Picture::Type(34));
        assert!(!keep(&path, b"not a picture"));
        assert!(!path.exists());
        assert!(!temporary(&path).exists());
    }

    /// Draws one frame with a central panel, and drops the textures the test does not upload.
    fn frame(ctx: &Context, mut draw: impl FnMut(&mut Ui)) {
        frame_output(ctx, &mut draw);
    }

    /// Draws one frame with a central panel and returns its shapes.
    fn frame_output(ctx: &Context, mut draw: impl FnMut(&mut Ui)) -> egui::FullOutput {
        let mut output = ctx.run_ui(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| draw(ui));
        });
        output.textures_delta.clear();
        output
    }

    /// The shapes painted strictly inside `rect`: a drawn placeholder has them and the loading
    /// blank does not.
    fn marks_inside(output: &egui::FullOutput, rect: egui::Rect) -> usize {
        output
            .shapes
            .iter()
            .filter(|clipped| {
                if let egui::Shape::Rect(shape) = &clipped.shape {
                    rect.contains_rect(shape.rect) && shape.rect != rect
                } else {
                    false
                }
            })
            .count()
    }

    /// A fetch that waits until the test releases it, and then fails.
    #[derive(Default)]
    struct Gate {
        released: Mutex<bool>,
        changed: std::sync::Condvar,
    }

    impl Gate {
        fn release(&self) {
            if let Ok(mut released) = self.released.lock() {
                *released = true;
                self.changed.notify_all();
            }
        }
    }

    struct Held(Arc<Gate>);

    impl Fetch for Held {
        fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
            let mut released = self.0.released.lock().map_err(|error| error.to_string())?;
            while !*released {
                released = self
                    .0
                    .changed
                    .wait(released)
                    .map_err(|error| error.to_string())?;
            }
            Err("offline".to_owned())
        }
    }

    #[test]
    fn a_failed_picture_draws_the_placeholder_not_the_loading_blank() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let gate = Arc::new(Gate::default());
        init(&ctx, dir.path(), Arc::new(Held(Arc::clone(&gate))));
        let mut rect = egui::Rect::NOTHING;
        let output = frame_output(&ctx, |ui| {
            rect = show(ui, Picture::Type(34), 16.0).rect;
        });
        assert_eq!(
            rect.size(),
            vec2(16.0, 16.0),
            "the loading blank keeps the picture's size"
        );
        assert_eq!(marks_inside(&output, rect), 0, "no marks while loading");

        gate.release();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let failed = state(&ctx).is_some_and(|state| {
                state
                    .lock()
                    .is_ok_and(|state| state.failed.contains(&Picture::Type(34)))
            });
            if failed {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the failed fetch is recorded in time"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let output = frame_output(&ctx, |ui| {
            rect = show(ui, Picture::Type(34), 16.0).rect;
        });
        assert_eq!(rect.size(), vec2(16.0, 16.0));
        assert!(
            marks_inside(&output, rect) > 0,
            "a failed picture draws the placeholder"
        );
    }

    #[test]
    fn show_allocates_a_square_and_later_loads_the_kept_file() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        init(&ctx, dir.path(), Arc::new(Offline));
        let mut rect = egui::Rect::NOTHING;
        frame(&ctx, |ui| rect = show(ui, Picture::Type(34), 16.0).rect);
        assert!(!is_loaded(&ctx, Picture::Type(34)));
        assert_eq!(rect.size(), vec2(16.0, 16.0));

        let path = cache_path(dir.path(), Picture::Type(34));
        assert!(keep(&path, &red_png()));
        frame(&ctx, |ui| rect = show(ui, Picture::Type(34), 16.0).rect);
        assert!(is_loaded(&ctx, Picture::Type(34)));
        assert_eq!(rect.size(), vec2(16.0, 16.0));
    }

    struct Counting(AtomicUsize);

    impl Fetch for Counting {
        fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err("offline".to_owned())
        }
    }

    /// Waits until no fetch is running. A picture is pending before its thread starts and until
    /// its result is recorded, so every request is counted when this returns.
    fn wait_for_fetches(ctx: &Context) {
        let state = state(ctx).expect("the pictures are set up");
        let end = Instant::now() + Duration::from_secs(10);
        while !state.lock().expect("the state").pending.is_empty() {
            assert!(Instant::now() < end, "a fetch did not end in 10 seconds");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_failed_picture_is_not_fetched_again() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let fetch = Arc::new(Counting(AtomicUsize::new(0)));
        let images_fetch = Arc::clone(&fetch);
        let images_fetch: Arc<dyn Fetch> = images_fetch;
        init(&ctx, dir.path(), images_fetch);
        for _ in 0..3 {
            frame(&ctx, |ui| {
                show(ui, Picture::Type(34), 16.0);
            });
            wait_for_fetches(&ctx);
        }
        assert_eq!(fetch.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn show_at_draws_the_placeholder_at_the_requested_size() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        init(&ctx, dir.path(), Arc::new(Offline));
        let mut size = Vec2::ZERO;
        frame(&ctx, |ui| {
            let login = Picture::Login { dark: true };
            size = show_at(ui, login, vec2(270.0, 45.0), Sense::click())
                .rect
                .size();
        });
        assert_eq!(size, vec2(270.0, 45.0));
    }

    /// A fetch can end between the caller's look for the kept file and the lock.
    #[test]
    fn a_picture_kept_since_the_caller_looked_is_not_fetched_again() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let net = Arc::new(skin_net(""));
        let fetch: Arc<dyn Fetch> = Arc::clone(&net) as Arc<dyn Fetch>;
        init(&ctx, dir.path(), fetch);
        let picture = Picture::Skin(2555);
        let path = cache_path(dir.path(), picture);
        assert!(keep(&path, &red_png()));
        let state = state(&ctx).expect("the pictures are set up");

        let started = start_fetch(&ctx, &state, picture, path);

        assert!(!matches!(started, FetchStart::Started));
        assert!(!is_fetching(&ctx));
        assert!(net.calls().is_empty());
    }

    #[test]
    fn ready_starts_one_fetch_while_the_picture_is_missing() {
        let login = Picture::Login { dark: true };
        let bare = Context::default();
        assert!(!ready(&bare, login));

        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let fetch = Arc::new(Counting(AtomicUsize::new(0)));
        let images_fetch = Arc::clone(&fetch);
        let images_fetch: Arc<dyn Fetch> = images_fetch;
        init(&ctx, dir.path(), images_fetch);
        assert!(!ready(&ctx, login));
        wait_for_fetches(&ctx);
        assert!(!ready(&ctx, login));
        wait_for_fetches(&ctx);
        assert_eq!(fetch.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ready_is_true_when_the_picture_is_kept() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let login = Picture::Login { dark: true };
        let path = cache_path(dir.path(), login);
        assert!(keep(&path, &red_png()));
        init(&ctx, dir.path(), Arc::new(Offline));
        assert!(ready(&ctx, login));
    }

    #[test]
    fn a_failed_login_picture_is_fetched_once_and_keeps_its_size() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let fetch = Arc::new(Counting(AtomicUsize::new(0)));
        let images_fetch = Arc::clone(&fetch);
        let images_fetch: Arc<dyn Fetch> = images_fetch;
        init(&ctx, dir.path(), images_fetch);
        for _ in 0..2 {
            let mut size = Vec2::ZERO;
            frame(&ctx, |ui| {
                let login = Picture::Login { dark: true };
                size = show_at(ui, login, vec2(270.0, 45.0), Sense::click())
                    .rect
                    .size();
            });
            assert_eq!(size, vec2(270.0, 45.0));
            wait_for_fetches(&ctx);
        }
        assert_eq!(fetch.0.load(Ordering::SeqCst), 1);
    }

    const BUILD_URL_TEST: &str = "https://binaries.eveonline.com/eveclient_TQ.json";
    const PLATFORM_URL: &str = "https://binaries.eveonline.com/eveonline_3857798.txt";
    const RESFILE_INDEX_URL: &str = "https://binaries.eveonline.com/1d/1d34143a37d4b739_test";
    const ICON_2555_URL: &str = "https://resources.eveonline.com/e1/e1e464c2b1af4998_test";
    const ICON_2515_URL: &str = "https://resources.eveonline.com/a7/a7a588e2802690ec_test";
    const GREY_ICON_URL: &str = "https://resources.eveonline.com/ff/ff00000000000000_grey";

    /// A fake network that answers the client build, file list, resource index and SKIN icons.
    struct FakeNet {
        answers: HashMap<String, Vec<u8>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeNet {
        fn new(answers: HashMap<String, Vec<u8>>) -> Self {
            Self {
                answers,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .map(|calls| calls.clone())
                .unwrap_or_default()
        }

        fn count(&self, url: &str) -> usize {
            self.calls().iter().filter(|called| *called == url).count()
        }
    }

    impl Fetch for FakeNet {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(url.to_owned());
            }
            self.answers
                .get(url)
                .cloned()
                .ok_or_else(|| format!("no answer for {url}"))
        }
    }

    /// The network answers for the full SKIN fetch chain, serving `2555.png` red, `2515.png`
    /// blue and the grey SKIN icon grey. `index_extra` lines are added to the resource index.
    fn skin_net(index_extra: &str) -> FakeNet {
        let index = format!(
            "res:/ui/texture/classes/skins/icons/2555.png,e1/e1e464c2b1af4998_test,088e,3471,3544\n\
             res:/ui/texture/classes/skins/icons/2515.png,a7/a7a588e2802690ec_test,2f2d,4053,4126\n\
             res:/ui/texture/icons/skin-icon-16.png,ff/ff00000000000000_grey,00,200,220\n\
             res:/ui/texture/classes/other.png,00/other,00,1,2\n{index_extra}"
        );
        let platform = "app:/eveclient.exe,00/client,00,1,2\n\
                        app:/resfileindex.txt,1d/1d34143a37d4b739_test,11,100,120\n";
        let mut answers = HashMap::new();
        answers.insert(
            BUILD_URL_TEST.to_owned(),
            br#"{"build": "3857798", "platform": "Windows"}"#.to_vec(),
        );
        answers.insert(PLATFORM_URL.to_owned(), platform.as_bytes().to_vec());
        answers.insert(RESFILE_INDEX_URL.to_owned(), gzip(index.as_bytes()));
        answers.insert(ICON_2555_URL.to_owned(), gzip(&red_png()));
        answers.insert(ICON_2515_URL.to_owned(), gzip(&blue_png()));
        answers.insert(GREY_ICON_URL.to_owned(), gzip(&grey_png()));
        FakeNet::new(answers)
    }

    fn skin_icons() -> TypeIcons {
        let mut icons = TypeIcons::default();
        icons.set(78_784, TypeIcon::Skin(Some(2555)));
        icons.set(55_309, TypeIcon::Skin(Some(2515)));
        icons
    }

    /// Runs frames until `pictures` are loaded, failing after five seconds.
    fn wait_for_loaded(ctx: &Context, pictures: &[u32]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            frame(ctx, |ui| {
                for &type_id in pictures {
                    show(ui, Picture::Type(type_id), 16.0);
                }
            });
            if pictures
                .iter()
                .all(|&type_id| is_loaded(ctx, Picture::Type(type_id)))
            {
                return;
            }
            assert!(Instant::now() < deadline, "the pictures load in time");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn skin_icons_fetch_the_index_once_and_keep_both_icons() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let net = Arc::new(skin_net(""));
        let fetch: Arc<dyn Fetch> = Arc::clone(&net) as Arc<dyn Fetch>;
        init(&ctx, dir.path(), fetch);
        set_types(&ctx, skin_icons());

        wait_for_loaded(&ctx, &[78_784, 55_309]);
        assert_eq!(net.count(BUILD_URL_TEST), 1);
        assert_eq!(net.count(PLATFORM_URL), 1);
        assert_eq!(net.count(RESFILE_INDEX_URL), 1);
        assert_eq!(net.count(ICON_2555_URL), 1);
        assert_eq!(net.count(ICON_2515_URL), 1);
        assert_eq!(net.calls().len(), 5);
        assert!(dir.path().join("skins-index-3857798.txt").is_file());
        let saved = fs::read_to_string(dir.path().join("skins-index-3857798.txt"))
            .expect("the saved index");
        assert!(saved.contains("2555.png"));
        assert!(saved.contains("skin-icon-16.png"));
        assert!(!saved.contains("other.png"));

        let red = cached(&cache_path(dir.path(), Picture::Skin(2555))).expect("the 2555 icon");
        assert_eq!(red.pixels[0].to_array(), [255, 0, 0, 255]);
        let blue = cached(&cache_path(dir.path(), Picture::Skin(2515))).expect("the 2515 icon");
        assert_eq!(blue.pixels[0].to_array(), [0, 0, 255, 255]);
    }

    #[test]
    fn a_second_run_uses_the_kept_skin_icons_and_fetches_nothing() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let net = Arc::new(skin_net(""));
        let fetch: Arc<dyn Fetch> = Arc::clone(&net) as Arc<dyn Fetch>;
        init(&ctx, dir.path(), fetch);
        set_types(&ctx, skin_icons());
        wait_for_loaded(&ctx, &[78_784, 55_309]);

        let second = Context::default();
        let again = Arc::new(skin_net(""));
        let fetch: Arc<dyn Fetch> = Arc::clone(&again) as Arc<dyn Fetch>;
        init(&second, dir.path(), fetch);
        set_types(&second, skin_icons());
        wait_for_loaded(&second, &[78_784, 55_309]);
        assert!(again.calls().is_empty());
    }

    #[test]
    fn a_skin_without_a_mapping_uses_the_grey_skin_icon() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let net = Arc::new(skin_net(""));
        let fetch: Arc<dyn Fetch> = Arc::clone(&net) as Arc<dyn Fetch>;
        init(&ctx, dir.path(), fetch);
        let mut icons = TypeIcons::default();
        icons.set(1000, TypeIcon::Skin(None));
        set_types(&ctx, icons);

        wait_for_loaded(&ctx, &[1000]);
        assert_eq!(net.count(GREY_ICON_URL), 1);
        assert_eq!(net.count(ICON_2555_URL), 0);
        let grey = cached(&cache_path(dir.path(), Picture::SkinGrey)).expect("the grey icon");
        assert_eq!(grey.pixels[0].to_array(), [128, 128, 128, 255]);
    }

    #[test]
    fn a_skin_material_missing_from_the_index_uses_the_grey_skin_icon() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let net = Arc::new(skin_net(""));
        let fetch: Arc<dyn Fetch> = Arc::clone(&net) as Arc<dyn Fetch>;
        init(&ctx, dir.path(), fetch);
        let mut icons = TypeIcons::default();
        icons.set(78_784, TypeIcon::Skin(Some(7777)));
        set_types(&ctx, icons);

        wait_for_loaded(&ctx, &[78_784]);
        assert_eq!(net.count(GREY_ICON_URL), 1);
        assert!(
            !dir.path().join("skins-7777.png").exists(),
            "the grey fallback is not kept as the material icon"
        );
        let grey = cached(&cache_path(dir.path(), Picture::SkinGrey)).expect("the grey icon");
        assert_eq!(grey.pixels[0].to_array(), [128, 128, 128, 255]);
        assert!(is_loaded(&ctx, Picture::Type(78_784)));
    }

    #[test]
    fn a_failed_index_fetch_draws_a_placeholder_and_is_not_retried() {
        let dir = tempdir().expect("a temporary folder");
        let ctx = Context::default();
        let fetch = Arc::new(Counting(AtomicUsize::new(0)));
        let images_fetch: Arc<dyn Fetch> = Arc::clone(&fetch) as Arc<dyn Fetch>;
        init(&ctx, dir.path(), images_fetch);
        set_types(&ctx, skin_icons());
        let mut rect = egui::Rect::NOTHING;
        let mut output = None;
        for _ in 0..3 {
            output = Some(frame_output(&ctx, |ui| {
                rect = show(ui, Picture::Type(78_784), 16.0).rect;
            }));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fetch.0.load(Ordering::SeqCst), 1);
        let output = output.expect("a frame was drawn");
        assert!(
            marks_inside(&output, rect) > 0,
            "the failed SKIN draws the placeholder"
        );
    }

    #[test]
    fn an_older_saved_index_is_fetched_again() {
        let dir = tempdir().expect("a temporary folder");
        fs::write(
            dir.path().join("skins-index-1.txt"),
            "res:/ui/texture/icons/skin-icon-16.png,old/path\n",
        )
        .expect("the old index");
        let ctx = Context::default();
        let net = Arc::new(skin_net(""));
        let fetch: Arc<dyn Fetch> = Arc::clone(&net) as Arc<dyn Fetch>;
        init(&ctx, dir.path(), fetch);
        set_types(&ctx, skin_icons());

        wait_for_loaded(&ctx, &[78_784]);
        assert_eq!(net.count(RESFILE_INDEX_URL), 1);
        assert!(dir.path().join("skins-index-3857798.txt").is_file());
        assert!(!dir.path().join("skins-index-1.txt").exists());
    }
}
