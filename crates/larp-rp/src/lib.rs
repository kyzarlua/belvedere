use std::collections::VecDeque;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use larp_ui::primitives::{Rect, SLOT_CORNER, SLOT_MIDDLE, SLOT_TOP};
use larp_ui::theme::{Rgba, TypeToken};
use larp_ui::views::Painter;

mod clock;
mod menu;
mod voice;

pub use clock::bind as bind_clock;

const SEND_EVERY: Duration = Duration::from_millis(100);
const HELLO_EVERY: Duration = Duration::from_secs(2);
const SERVER_TIMEOUT: Duration = Duration::from_secs(5);
const CHAT_KEEP: usize = 10;
const CHAT_SHOW_S: f32 = 10.0;
const NAME_MAX: usize = 24;
const INPUT_MAX: usize = 120;
const TAG_RANGE_M: f32 = 150.0;
const VOICE_M: f32 = 30.0;
const SLOTS: usize = 3;
const PART_MAX: usize = 20;

const WHITE: Rgba = Rgba::hex(0xFFFFFF);
const ACCENT: Rgba = Rgba::hex(0xF55A68);
const DANGER: Rgba = Rgba::hex(0xE5484D);
const GLASS: Rgba = Rgba::hex(0x080A10).with_alpha(184);
const GLASS_CHAT: Rgba = Rgba::hex(0x08080C).with_alpha(140);
const EDGE: Rgba = WHITE.with_alpha(26);
const MUTED: Rgba = WHITE.with_alpha(140);
const FAINT: Rgba = WHITE.with_alpha(77);
const SHADOW: Rgba = Rgba::hex(0x000000).with_alpha(128);
const ME: Rgba = Rgba::hex(0xC792EA);
const DO: Rgba = Rgba::hex(0x7FD1B9);
const MP: Rgba = Rgba::hex(0xF5C451);
const RADIO: Rgba = Rgba::hex(0x6BD968);
const DICE: Rgba = Rgba::hex(0x8AB4F8);

const WM_KEYDOWN: u32 = 0x0100;
const WM_DEADCHAR: u32 = 0x0103;
const VK_BACK: usize = 0x08;
const VK_TAB: usize = 0x09;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const VK_LEFT: usize = 0x25;
const VK_UP: usize = 0x26;
const VK_RIGHT: usize = 0x27;
const VK_DOWN: usize = 0x28;
const VK_DELETE: usize = 0x2E;
const VK_T: usize = 0x54;
const VK_F2: usize = 0x71;

struct Config {
    server: String,
    name: String,
    id: String,
    voice_key: char,
}

#[derive(Clone, Copy)]
struct View {
    right: [f32; 3],
    up: [f32; 3],
    back: [f32; 3],
    pos: [f32; 3],
    tan_half_fov: f32,
    aspect: f32,
    near: f32,
}

struct Remote {
    id: u32,
    name: String,
    pos: [f32; 3],
}

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Connecting,
    Select,
    Create,
    Playing,
}

#[derive(Clone)]
struct Character {
    first: String,
    last: String,
    birth: String,
    sex: char,
    job: String,
}

struct Form {
    first: String,
    last: String,
    birth: String,
    female: bool,
    field: usize,
}

impl Form {
    const fn new() -> Self {
        Self { first: String::new(), last: String::new(), birth: String::new(), female: false, field: 0 }
    }
}

struct ChatLine {
    name: Option<String>,
    text: String,
    at: Instant,
    color: Rgba,
    tinted: bool,
}

struct State {
    view: Option<View>,
    me: Option<u32>,
    max: usize,
    full: bool,
    denied: Option<String>,
    last_heard: Option<Instant>,
    remotes: Vec<Remote>,
    lines: VecDeque<ChatLine>,
    outbox: Vec<String>,
    input: String,
    screen: Screen,
    chars: [Option<Character>; SLOTS],
    chosen: usize,
    form: Form,
    error: Option<String>,
    confirm_delete: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    view: None,
    me: None,
    max: 0,
    full: false,
    denied: None,
    last_heard: None,
    remotes: Vec::new(),
    lines: VecDeque::new(),
    outbox: Vec::new(),
    input: String::new(),
    screen: Screen::Connecting,
    chars: [None, None, None],
    chosen: 0,
    form: Form::new(),
    error: None,
    confirm_delete: false,
});
static CHAT_OPEN: AtomicBool = AtomicBool::new(false);
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
static MENU_SHOWN: AtomicBool = AtomicBool::new(false);

fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn started() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

fn clean_name(raw: &str) -> String {
    let name: String = raw
        .trim()
        .chars()
        .map(|c| if c.is_whitespace() || c == ';' { '_' } else { c })
        .filter(|c| !c.is_control())
        .take(NAME_MAX)
        .collect();
    if name.is_empty() { "Joueur".to_string() } else { name }
}

fn config() -> Option<&'static Config> {
    static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
    CONFIG.get_or_init(load_config).as_ref()
}

fn load_config() -> Option<Config> {
    let file = std::env::current_exe().ok()?.with_file_name("rp.ini");
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let (mut server, mut name, mut voice_key) = (None, None, 'N');
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "server" => server = Some(value.trim().to_string()),
                "name" => name = Some(value.trim().to_string()),
                "voice_key" => voice_key = value.trim().chars().next().filter(char::is_ascii_alphanumeric).unwrap_or('N'),
                _ => {}
            }
        }
    }
    if let Ok(v) = std::env::var("LARP_RP_SERVER") {
        server = Some(v);
    }
    if let Ok(v) = std::env::var("LARP_RP_NAME") {
        name = Some(v);
    }
    let server = server.filter(|s| !s.is_empty())?;
    Some(Config { server, name: clean_name(name.as_deref().unwrap_or("")), id: identity(), voice_key })
}

fn identity() -> String {
    let file = std::env::current_exe().map(|exe| exe.with_file_name("rp-id.txt")).unwrap_or_default();
    let saved = std::fs::read_to_string(&file).unwrap_or_default().trim().to_string();
    if saved.len() >= 16 && saved.chars().all(|c| c.is_ascii_alphanumeric()) {
        return saved;
    }
    let id: String = (0..2).map(|_| format!("{:016x}", RandomState::new().build_hasher().finish())).collect();
    let _ = std::fs::write(&file, &id);
    id
}

pub fn active() -> bool {
    let Some(config) = config() else {
        return false;
    };
    static THREAD: OnceLock<()> = OnceLock::new();
    THREAD.get_or_init(|| {
        started();
        let _ = std::thread::Builder::new().name("larp-rp".into()).spawn(move || run(config));
    });
    true
}

pub fn chat_open() -> bool {
    CHAT_OPEN.load(Ordering::Relaxed)
}

pub fn takes_input() -> bool {
    chat_open() || menu_open()
}

fn menu_open() -> bool {
    MENU_OPEN.load(Ordering::Relaxed) && MENU_SHOWN.load(Ordering::Relaxed)
}

fn set_screen(s: &mut State, screen: Screen) {
    s.screen = screen;
    s.error = None;
    s.confirm_delete = false;
    MENU_OPEN.store(matches!(screen, Screen::Select | Screen::Create), Ordering::Relaxed);
}

fn system_line(s: &mut State, text: String) {
    push_line(s, ChatLine { name: None, text, at: Instant::now(), color: MUTED, tinted: false });
}

fn push_line(s: &mut State, line: ChatLine) {
    if s.lines.len() >= CHAT_KEEP {
        s.lines.pop_front();
    }
    s.lines.push_back(line);
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(v: [f32; 3]) -> [f32; 3] {
    let len = dot(v, v).sqrt().max(1e-6);
    [v[0] / len, v[1] / len, v[2] / len]
}

pub fn publish_camera(matrix: [[f32; 4]; 4], near: f32, fov_degrees: f32, aspect: f32) {
    if config().is_none() || !(fov_degrees > 1.0 && fov_degrees < 179.0 && aspect > 0.0) {
        return;
    }
    let row = |i: usize| [matrix[i][0], matrix[i][1], matrix[i][2]];
    let view = View {
        right: unit(row(0)),
        up: unit(row(1)),
        back: unit(row(2)),
        pos: row(3),
        tan_half_fov: (fov_degrees.to_radians() * 0.5).tan(),
        aspect,
        near: near.max(0.05),
    };
    if view.pos.iter().all(|v| v.is_finite()) {
        lock().view = Some(view);
    }
}

fn run(config: &'static Config) {
    let socket = match UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect(&config.server).map(|()| s)) {
        Ok(s) => s,
        Err(e) => {
            system_line(&mut lock(), format!("Serveur {} injoignable : {e}", config.server));
            return;
        }
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(20)));
    voice::start(&socket, config.voice_key);
    let mut last_hello: Option<Instant> = None;
    let mut last_pos = Instant::now();
    let mut buf = [0u8; 4096];
    loop {
        let now = Instant::now();
        let (welcomed, pos, outbox) = {
            let mut s = lock();
            if s.me.is_some() && s.last_heard.is_some_and(|t| now - t > SERVER_TIMEOUT) {
                s.me = None;
                s.remotes.clear();
                s.chars = [None, None, None];
                set_screen(&mut s, Screen::Connecting);
                close_chat(&mut s);
                system_line(&mut s, "Connexion au serveur perdue".to_string());
            }
            (s.me.is_some(), s.view.map(|v| v.pos), std::mem::take(&mut s.outbox))
        };
        if !welcomed && last_hello.is_none_or(|t| now - t >= HELLO_EVERY) {
            let _ = socket.send(format!("HELLO {}\t{}", config.name, config.id).as_bytes());
            last_hello = Some(now);
        }
        if welcomed && now - last_pos >= SEND_EVERY {
            last_pos = now;
            if let Some([x, y, z]) = pos {
                let _ = socket.send(format!("POS {x:.2} {y:.2} {z:.2}").as_bytes());
            }
        }
        for message in outbox {
            let _ = socket.send(message.as_bytes());
        }
        match socket.recv(&mut buf) {
            Ok(n) if n > 2 && buf[0] == 0xFF && buf[1] == b'V' => voice::receive(&buf[2..n]),
            Ok(n) => {
                if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                    receive(text.trim_end());
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn receive(text: &str) {
    let (verb, rest) = text.split_once(' ').unwrap_or((text, ""));
    let mut s = lock();
    let now = Instant::now();
    match verb {
        "WELCOME" => {
            s.last_heard = Some(now);
            if s.me.is_none() {
                let mut parts = rest.split(' ');
                s.me = parts.next().and_then(|v| v.parse().ok());
                s.max = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                s.full = false;
                s.denied = None;
                set_screen(&mut s, Screen::Select);
                system_line(&mut s, "Connecté au serveur".to_string());
            }
        }
        "CHARS" => {
            s.chars = [None, None, None];
            for entry in rest.split(';') {
                let fields: Vec<&str> = entry.split('\t').collect();
                if let [slot, first, last, birth, sex, ref job @ ..] = fields[..]
                    && let Ok(slot) = slot.parse::<usize>()
                    && slot < SLOTS
                {
                    let sex = if sex == "f" { 'f' } else { 'm' };
                    s.chars[slot] =
                        Some(Character { first: first.to_string(), last: last.to_string(), birth: birth.to_string(), sex, job: job.first().map_or(String::new(), |j| j.to_string()) });
                }
            }
            if s.screen == Screen::Create {
                set_screen(&mut s, Screen::Select);
            }
        }
        "ERR" => s.error = Some(rest.to_string()),
        "PLAYING" => {
            set_screen(&mut s, Screen::Playing);
            system_line(&mut s, format!("Tu incarnes {rest}"));
        }
        "KICKED" => {
            if s.me.take().is_some() {
                s.remotes.clear();
                s.chars = [None, None, None];
                set_screen(&mut s, Screen::Connecting);
                close_chat(&mut s);
                system_line(&mut s, "Tu as été expulsé du serveur".to_string());
            }
        }
        "FULL" => {
            if !s.full {
                s.full = true;
                system_line(&mut s, "Serveur complet".to_string());
            }
        }
        "DENIED" => {
            if s.denied.as_deref() != Some(rest) {
                s.denied = Some(rest.to_string());
                system_line(&mut s, format!("Connexion refusée : {rest}"));
            }
        }
        "TIME" if s.screen == Screen::Playing => clock::apply(rest),
        "STATE" => {
            s.last_heard = Some(now);
            let me = s.me;
            s.remotes = rest
                .split(';')
                .filter_map(|entry| {
                    let mut parts = entry.split('\t');
                    let id: u32 = parts.next()?.parse().ok()?;
                    let name = parts.next()?.to_string();
                    let mut coord = || parts.next()?.parse::<f32>().ok();
                    let pos = [coord()?, coord()?, coord()?];
                    (Some(id) != me).then_some(Remote { id, name: format!("[{id}] {name}"), pos })
                })
                .collect();
        }
        "LINE" => {
            let mut parts = rest.splitn(3, '\t');
            if let (Some(kind), Some(label), Some(text)) = (parts.next(), parts.next(), parts.next()) {
                let (color, tinted) = match kind {
                    "me" => (ME, true),
                    "do" => (DO, true),
                    "ooc" => (MUTED, false),
                    "mp" => (MP, false),
                    "radio" => (RADIO, false),
                    "dice" => (DICE, true),
                    "staff" => (DANGER, false),
                    "say" => (ACCENT, false),
                    "pub" | "event" => (DICE, false),
                    "twt" => (MP, false),
                    _ => (MUTED, true),
                };
                match kind {
                    "mp" | "pub" | "twt" | "event" => play_sound("SystemNotification"),
                    "radio" => play_sound("SystemAsterisk"),
                    "staff" => play_sound("SystemExclamation"),
                    _ => {}
                }
                let name = (!label.is_empty()).then(|| label.to_string());
                push_line(&mut s, ChatLine { name, text: text.to_string(), at: now, color, tinted });
            }
        }
        "JOIN" => system_line(&mut s, format!("{rest} a rejoint la ville")),
        "LEAVE" => system_line(&mut s, format!("{rest} a quitté la ville")),
        _ => {}
    }
}

static PAD_HELD: AtomicU32 = AtomicU32::new(0);
const PAD_KEYS: [(u32, usize); 7] = [(0x2, VK_F2), (0x4, VK_RETURN), (0x8, VK_ESCAPE), (0x40, VK_UP), (0x80, VK_DOWN), (0x100, VK_LEFT), (0x200, VK_RIGHT)];

pub fn pad_buttons(buttons: u32) {
    let pressed = buttons & !PAD_HELD.swap(buttons, Ordering::Relaxed);
    if pressed == 0 || !active() || !MENU_OPEN.load(Ordering::Relaxed) {
        return;
    }
    for (bit, vk) in PAD_KEYS {
        if pressed & bit == 0 {
            continue;
        }
        if !MENU_SHOWN.load(Ordering::Relaxed) {
            MENU_SHOWN.store(vk == VK_F2, Ordering::Relaxed);
        } else {
            menu::key_down(vk, 0);
        }
    }
}

fn play_sound(alias: &str) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
    let wide: Vec<u16> = alias.encode_utf16().chain([0]).collect();
    unsafe { PlaySoundW(wide.as_ptr(), std::ptr::null_mut(), SND_ALIAS | SND_ASYNC | SND_NODEFAULT) };
}

pub fn window_message(message: u32, wparam: usize, lparam: isize) -> bool {
    if !active() {
        return false;
    }
    let keyboard = (WM_KEYDOWN..=WM_DEADCHAR).contains(&message);
    if MENU_OPEN.load(Ordering::Relaxed) && !MENU_SHOWN.load(Ordering::Relaxed) && message == WM_KEYDOWN && wparam == VK_F2 {
        MENU_SHOWN.store(true, Ordering::Relaxed);
        return true;
    }
    if menu_open() {
        if message == WM_KEYDOWN {
            menu::key_down(wparam, lparam);
        }
        return keyboard;
    }
    if !chat_open() {
        if message == WM_KEYDOWN && wparam == VK_T {
            let mut s = lock();
            if s.screen != Screen::Playing {
                return false;
            }
            s.input.clear();
            CHAT_OPEN.store(true, Ordering::Relaxed);
            return true;
        }
        return false;
    }
    if !keyboard {
        return false;
    }
    if message == WM_KEYDOWN {
        key_down(wparam, lparam);
    }
    true
}

fn close_chat(s: &mut State) {
    s.input.clear();
    CHAT_OPEN.store(false, Ordering::Relaxed);
}

fn key_down(vk: usize, lparam: isize) {
    let mut s = lock();
    match vk {
        VK_RETURN => {
            let message = s.input.trim().to_string();
            if !message.is_empty() {
                if s.screen == Screen::Playing {
                    s.outbox.push(format!("CHAT {message}"));
                } else {
                    system_line(&mut s, "Pas connecté au serveur".to_string());
                }
            }
            close_chat(&mut s);
        }
        VK_ESCAPE => close_chat(&mut s),
        VK_BACK => {
            s.input.pop();
        }
        _ => {
            for c in typed(vk, lparam) {
                if !c.is_control() && s.input.chars().count() < INPUT_MAX {
                    s.input.push(c);
                }
            }
        }
    }
}

fn typed(vk: usize, lparam: isize) -> Vec<char> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, ToUnicode};
    let mut keys = [0u8; 256];
    let mut out = [0u16; 8];
    let scan = ((lparam >> 16) & 0xFF) as u32;
    let n = unsafe {
        if GetKeyboardState(keys.as_mut_ptr()) == 0 {
            return Vec::new();
        }
        ToUnicode(vk as u32, scan, keys.as_ptr(), out.as_mut_ptr(), out.len() as i32, 0x4)
    };
    if n <= 0 {
        return Vec::new();
    }
    char::decode_utf16(out[..n as usize].iter().copied()).filter_map(Result::ok).collect()
}

fn token(size: f32, semibold: bool) -> TypeToken {
    TypeToken { size, line: size * 1.35, semibold }
}

fn project(v: &View, p: [f32; 3], w: f32, h: f32) -> Option<(f32, f32, f32)> {
    let d = sub(p, v.pos);
    let depth = -dot(d, v.back);
    if depth <= v.near {
        return None;
    }
    let nx = dot(d, v.right) / (depth * v.tan_half_fov * v.aspect);
    let ny = dot(d, v.up) / (depth * v.tan_half_fov);
    if nx.abs() > 1.1 || ny.abs() > 1.1 {
        return None;
    }
    Some(((nx * 0.5 + 0.5) * w, (0.5 - ny * 0.5) * h, dot(d, d).sqrt()))
}

fn framed(p: &mut Painter, r: Rect, radius: f32, edge: f32, fill: Rgba) {
    bordered(p, r, radius, edge, EDGE, fill);
}

fn bordered(p: &mut Painter, r: Rect, radius: f32, edge: f32, edge_color: Rgba, fill: Rgba) {
    p.rect(r, edge_color, radius);
    p.rect(Rect::new(r.x + edge, r.y + edge, r.w - 2.0 * edge, r.h - 2.0 * edge), fill, (radius - edge).max(0.0));
}

fn spaced(p: &mut Painter, s: &str, x: f32, baseline: f32, tok: TypeToken, color: Rgba, gap: f32) -> f32 {
    let mut cx = x;
    let mut one = [0u8; 4];
    for c in s.chars() {
        cx += p.text(c.encode_utf8(&mut one), cx, baseline, tok, color, false) + gap;
    }
    cx - x - gap
}

fn fit(p: &mut Painter, s: &str, tok: TypeToken, max_w: f32) -> String {
    if p.measure(s, tok, false) <= max_w {
        return s.to_string();
    }
    let mut cut: String = s.to_string();
    while !cut.is_empty() && p.measure(&format!("{cut}…"), tok, false) > max_w {
        cut.pop();
    }
    format!("{cut}…")
}

pub fn paint(p: &mut Painter) {
    p.set_screen_origin();
    if let Some(bit) = [SLOT_TOP, SLOT_CORNER, SLOT_MIDDLE].into_iter().find(|b| p.slot_mask() & b == 0) {
        p.begin_slot(bit);
    }
    let s = lock();
    let (w, h) = (p.full_w(), p.full_h());
    let vh = h / 100.0;
    match s.screen {
        Screen::Select if menu_open() => return menu::select(p, &s, w, h, vh),
        Screen::Create if menu_open() => return menu::create(p, &s, w, h, vh),
        _ => {}
    }
    if let Some(view) = s.view {
        tags(p, &s.remotes, &view, w, h, vh);
    }
    status(p, &s, w, vh);
    chat(p, &s, vh);
    p.set_opacity(1.0);
}

fn tags(p: &mut Painter, remotes: &[Remote], view: &View, w: f32, h: f32, vh: f32) {
    let name_tok = token(1.25 * vh, true);
    let dist_tok = token(1.05 * vh, false);
    let mut shown: Vec<_> = remotes
        .iter()
        .filter_map(|r| project(view, r.pos, w, h).map(|(x, y, d)| (r, x, y, d)))
        .filter(|&(.., d)| d <= TAG_RANGE_M)
        .collect();
    shown.sort_by(|a, b| b.3.total_cmp(&a.3));
    for (remote, x, y, d) in shown {
        p.set_opacity(1.0 - ((d - TAG_RANGE_M * 0.7) / (TAG_RANGE_M * 0.3)).clamp(0.0, 1.0));
        let dist = format!("{d:.0} m");
        let (pad, dot_d, gap) = (1.0 * vh, 0.6 * vh, 0.7 * vh);
        let name_w = p.measure(&remote.name, name_tok, false);
        let dist_w = p.measure(&dist, dist_tok, true);
        let bw = pad * 2.0 + dot_d + gap + name_w + gap + dist_w;
        let bh = 2.8 * vh;
        let r = Rect::new(x - bw * 0.5, y - bh, bw, bh);
        framed(p, r, 0.82 * vh, 0.09 * vh, GLASS);
        let mid = r.y + bh * 0.5;
        let dot_color = if voice::speaking(remote.id) { RADIO } else { ACCENT };
        p.rect(Rect::new(r.x + pad, mid - dot_d * 0.5, dot_d, dot_d), dot_color, dot_d * 0.5);
        let base = mid + name_tok.size * 0.36;
        let nx = r.x + pad + dot_d + gap;
        p.text(&remote.name, nx, base, name_tok, WHITE, false);
        p.text(&dist, nx + name_w + gap, base, dist_tok, MUTED, true);
    }
    p.set_opacity(1.0);
}

fn status(p: &mut Painter, s: &State, w: f32, vh: f32) {
    let label_tok = token(1.05 * vh, true);
    let value_tok = token(1.8 * vh, true);
    let (value, color) = if s.screen == Screen::Playing {
        (format!("{}/{}", s.remotes.len() + 1, s.max), WHITE)
    } else if s.full {
        ("COMPLET".to_string(), DANGER)
    } else if MENU_OPEN.load(Ordering::Relaxed) {
        ("F2 / View : personnage".to_string(), WHITE)
    } else {
        ("…".to_string(), MUTED)
    };
    let (label, label_color) = if voice::talking() { ("MICRO", RADIO) } else { ("KYZAR RP", ACCENT) };
    let gap = 0.22 * vh;
    let label_w = label.chars().count() as f32 * gap + p.measure(label, label_tok, false);
    let value_w = p.measure(&value, value_tok, true);
    let (pad, between) = (2.0 * vh, 1.6 * vh);
    let bw = pad * 2.0 + label_w + between + value_w;
    let bh = 4.2 * vh;
    let r = Rect::new(w - 2.2 * vh - bw, 3.0 * vh, bw, bh);
    framed(p, r, 0.82 * vh, 0.09 * vh, GLASS);
    let mid = r.y + bh * 0.5;
    spaced(p, label, r.x + pad, mid + label_tok.size * 0.36, label_tok, label_color, gap);
    p.text(&value, r.right() - pad - value_w, mid + value_tok.size * 0.36, value_tok, color, true);
}

fn chat(p: &mut Painter, s: &State, vh: f32) {
    let open = chat_open();
    let t = started().elapsed().as_secs_f32();
    let (x, width) = (2.2 * vh, 40.0 * vh);
    let mut y = 3.0 * vh;
    let text_tok = token(1.2 * vh, false);
    let name_tok = token(1.2 * vh, true);
    let line_h = 2.1 * vh;
    let shadow = 0.1 * vh;
    for line in &s.lines {
        let age = line.at.elapsed().as_secs_f32();
        let fade = if open { 1.0 } else { (CHAT_SHOW_S - age).clamp(0.0, 1.0) };
        if fade <= 0.0 {
            continue;
        }
        p.set_opacity(fade);
        let base = y + line_h * 0.7;
        match &line.name {
            Some(name) => {
                let label = format!("{name} ");
                let name_w = p.measure(&label, name_tok, false);
                let body = fit(p, &line.text, text_tok, width - name_w);
                p.text(&label, x + shadow, base + shadow, name_tok, SHADOW, false);
                p.text(&label, x, base, name_tok, line.color, false);
                p.text(&body, x + name_w + shadow, base + shadow, text_tok, SHADOW, false);
                p.text(&body, x + name_w, base, text_tok, if line.tinted { line.color } else { WHITE }, false);
            }
            None => {
                let body = fit(p, &format!("• {}", line.text), text_tok, width);
                p.text(&body, x + shadow, base + shadow, text_tok, SHADOW, false);
                p.text(&body, x, base, text_tok, MUTED, false);
            }
        }
        y += line_h;
    }
    p.set_opacity(1.0);
    if !open {
        return;
    }
    y += 0.4 * vh;
    let bh = 3.4 * vh;
    let radius = 0.5 * vh;
    let bar = Rect::new(x, y, width, bh);
    p.rect(bar, GLASS_CHAT, radius);
    let border = 0.12 * vh;
    p.rect_corners(Rect::new(x, y + bh - border, width, border), ACCENT.with_alpha(179), [0.0, 0.0, radius, radius]);
    let mid = y + bh * 0.5;
    let icon_tok = token(1.1 * vh, true);
    let icon_x = x + 1.0 * vh;
    let icon_w = p.text("›", icon_x, mid + icon_tok.size * 0.36, icon_tok, ACCENT.with_alpha(204), false);
    let tx = icon_x + icon_w + 0.8 * vh;
    let base = mid + text_tok.size * 0.36;
    let room = x + width - 1.0 * vh - tx;
    let typed_w = if s.input.is_empty() {
        p.text("Message, /me, /do, /ooc, /mp, /r, /dés…", tx, base, text_tok, FAINT, false);
        0.0
    } else {
        let mut shown = s.input.as_str();
        while !shown.is_empty() && p.measure(shown, text_tok, false) > room {
            let mut chars = shown.chars();
            chars.next();
            shown = chars.as_str();
        }
        p.text(shown, tx, base, text_tok, WHITE, false)
    };
    if (t * 2.0) as u32 % 2 == 0 {
        p.rect(Rect::new(tx + typed_w + 0.1 * vh, mid - 0.75 * vh, 0.12 * vh, 1.5 * vh), ACCENT, 0.0);
    }
}

