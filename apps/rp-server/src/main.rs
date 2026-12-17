use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::fs::OpenOptions;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, ErrorKind, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_PLAYERS: usize = 32;
const TIMEOUT: Duration = Duration::from_secs(5);
const STATE_EVERY: Duration = Duration::from_millis(100);
const NAME_MAX: usize = 24;
const CHAT_MAX: usize = 120;
const SLOTS: usize = 3;
const PART_MAX: usize = 20;
const KICK_BAN: Duration = Duration::from_secs(300);
const NEWS_MAX: usize = 1400;
const NEAR_M: f32 = 20.0;
const TOKEN_MIN: usize = 16;
const TOKEN_MAX: usize = 64;
const RADIO_MAX: usize = 8;
const VOICE_M: f32 = 30.0;
const VOICE_MAX: usize = 400;
const CLOCK_EVERY: Duration = Duration::from_secs(2);
const CLOCK_SAVE_TICKS: u32 = 30;
const PUB_COOLDOWN: Duration = Duration::from_secs(60);
const PUB_KEEP: usize = 10;
const EVENT_MAX: usize = 10;
const JOB_MAX: usize = 40;
const BIO_MAX: usize = 120;
const BACKUP_EVERY: Duration = Duration::from_secs(86_400);
const BACKUP_KEEP: usize = 7;
const BACKUP_FILES: [&str; 8] =
    ["personnages.txt", "comptes.txt", "staff.txt", "whitelist.txt", "bans.txt", "horloge.txt", "profils.txt", "evenements.txt"];
const HELP: &str = "LINE info\t\tCommandes : /me /do /ooc /mp <id> /radio <fréquence> /r /dés /pub /twt /event /metier /bio /profil <id>";

#[derive(Clone)]
struct Character {
    first: String,
    last: String,
    birth: String,
    sex: char,
}

struct Player {
    id: u32,
    account: String,
    character: Option<String>,
    pos: [f32; 3],
    seen: Instant,
    radio: Option<String>,
    pub_at: Option<Instant>,
}

struct Server {
    socket: UdpSocket,
    players: HashMap<SocketAddr, Player>,
    next_id: u32,
    saved: HashMap<String, [Option<Character>; SLOTS]>,
    dir: PathBuf,
    name: String,
    tokens: HashMap<String, String>,
    kicked: HashMap<IpAddr, Instant>,
    clock: f64,
    clock_at: Instant,
    game_rate: f64,
    utc_offset: i64,
    country: Option<String>,
}

fn valid_part(s: &str) -> bool {
    let n = s.chars().count();
    (2..=PART_MAX).contains(&n)
        && s.chars().all(|c| c.is_alphabetic() || c == '-' || c == '\'' || c == ' ')
        && !s.starts_with(' ')
        && !s.ends_with(' ')
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn valid_birth(s: &str) -> bool {
    let parts: Vec<u32> = s.split('-').filter_map(|p| p.parse().ok()).collect();
    let [y, m, d] = parts[..] else { return false };
    s.len() == 10 && (1900..=2010).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)
}

fn parse_character(fields: &[&str]) -> Option<Character> {
    let [first, last, birth, sex] = fields else { return None };
    let sex = match *sex {
        "m" => 'm',
        "f" => 'f',
        _ => return None,
    };
    (valid_part(first) && valid_part(last) && valid_birth(birth)).then(|| Character {
        first: first.to_string(),
        last: last.to_string(),
        birth: birth.to_string(),
        sex,
    })
}

fn load(file: &Path) -> HashMap<String, [Option<Character>; SLOTS]> {
    let mut saved: HashMap<String, [Option<Character>; SLOTS]> = HashMap::new();
    for line in std::fs::read_to_string(file).unwrap_or_default().lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        if let [account, slot, rest @ ..] = &fields[..]
            && let Ok(slot) = slot.parse::<usize>()
            && slot < SLOTS
            && let Some(c) = parse_character(rest)
        {
            saved.entry(account.to_string()).or_default()[slot] = Some(c);
        }
    }
    saved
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

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

fn write_lines(path: &Path, lines: &[String]) {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    if let Err(e) = std::fs::write(path, text) {
        eprintln!("écriture impossible ({}) : {e}", path.display());
    }
}

fn word(line: &str, n: usize) -> &str {
    line.split_whitespace().nth(n).unwrap_or("")
}

fn after_words(line: &str, n: usize) -> &str {
    let mut rest = line.trim_start();
    for _ in 0..n {
        rest = rest.split_once(char::is_whitespace).map_or("", |(_, r)| r.trim_start());
    }
    rest
}

fn roll(sides: u64) -> u64 {
    RandomState::new().build_hasher().finish() % sides + 1
}

fn dist2(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn stamp() -> String {
    let secs = unix_now();
    let ((y, m, d), rem) = (civil(secs.div_euclid(86400)), secs.rem_euclid(86400));
    format!("{y}-{m:02}-{d:02} {:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn parse_when(when: &str) -> Option<i64> {
    let (date, time) = when.split_once(' ')?;
    let d: Vec<i64> = date.split('-').filter_map(|p| p.parse().ok()).collect();
    let (h, m) = time.split_once(':')?;
    let (h, m) = (h.parse::<i64>().ok().filter(|h| (0..24).contains(h))?, m.parse::<i64>().ok().filter(|m| (0..60).contains(m))?);
    let [y, mo, day] = d[..] else { return None };
    (date.len() == 10 && (2000..=2999).contains(&y) && (1..=12).contains(&mo) && day >= 1 && day <= i64::from(days_in_month(y as u32, mo as u32)))
        .then(|| days_from_civil(y, mo, day) * 86400 + h * 3600 + m * 60)
}

fn ini(path: &Path, key: &str) -> Option<String> {
    lines(path)
        .iter()
        .find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string()))
        .filter(|v| !v.is_empty())
}

impl Server {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn send(&self, to: SocketAddr, message: &str) {
        let _ = self.socket.send_to(message.as_bytes(), to);
    }

    fn broadcast(&self, message: &str) {
        for addr in self.players.keys() {
            self.send(*addr, message);
        }
    }

    fn log(&self, text: &str) {
        println!("{text}");
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(self.path("serveur.log")) {
            let _ = writeln!(f, "[{} UTC] {text}", stamp());
        }
    }

    fn handle(&mut self, from: SocketAddr, text: &str) {
        let (verb, rest) = text.split_once(' ').unwrap_or((text, ""));
        match verb {
            "HELLO" => self.hello(from, rest),
            "PING" => self.pong(from),
            "NEWS" => self.news(from),
            "RULES" => self.text_file(from, "RULES", "regles.txt"),
            "POS" => {
                let mut parts = rest.split(' ').filter_map(|v| v.parse::<f32>().ok());
                if let (Some(player), Some(x), Some(y), Some(z)) =
                    (self.players.get_mut(&from), parts.next(), parts.next(), parts.next())
                    && x.is_finite()
                    && y.is_finite()
                    && z.is_finite()
                {
                    player.pos = [x, y, z];
                    player.seen = Instant::now();
                }
            }
            "CHAT" => self.chat(from, rest),
            "CREATE" => self.create(from, rest),
            "DELETE" => self.delete(from, rest),
            "PLAY" => self.play(from, rest),
            "BYE" => self.leave(from),
            _ => {}
        }
    }

    fn chat(&mut self, from: SocketAddr, rest: &str) {
        let Some(player) = self.players.get_mut(&from) else { return };
        player.seen = Instant::now();
        let Some(name) = player.character.clone() else { return };
        let message: String = rest.trim().chars().filter(|c| !c.is_control()).take(CHAT_MAX).collect();
        if message.is_empty() {
            return;
        }
        self.log(&format!("[chat] {name}: {message}"));
        let (cmd, arg) = match message.strip_prefix('/') {
            Some(m) => (word(m, 0).to_lowercase(), after_words(m, 1).to_string()),
            None => (String::new(), message.clone()),
        };
        match cmd.as_str() {
            "" => self.near(from, &format!("LINE say\t{name}\t{arg}")),
            "me" if !arg.is_empty() => self.near(from, &format!("LINE me\t* {name}\t{arg}")),
            "do" if !arg.is_empty() => self.near(from, &format!("LINE do\t*\t{arg} (( {name} ))")),
            "ooc" | "hrp" if !arg.is_empty() => self.broadcast(&format!("LINE ooc\t[HRP] {name}\t{arg}")),
            "mp" => self.private(from, &name, &arg),
            "des" | "dés" | "de" | "dé" => {
                let sides = arg.parse::<u64>().ok().filter(|n| (2..=100).contains(n)).unwrap_or(6);
                self.near(from, &format!("LINE dice\t{name}\tlance un dé {sides} : {}", roll(sides)));
            }
            "radio" => self.tune(from, &arg),
            "pub" | "twt" if !arg.is_empty() => self.advert(from, &name, &cmd, &arg),
            "event" | "events" => self.events(Some(from), &arg),
            "metier" | "métier" => self.set_profile(from, &name, 2, &arg, JOB_MAX),
            "bio" => self.set_profile(from, &name, 3, &arg, BIO_MAX),
            "profil" => self.show_profile(from, &arg),
            "r" if !arg.is_empty() => self.radio(from, &name, &arg),
            _ if self.staff_role(from).is_some() && self.admin(Some(from), &cmd, &arg) => {}
            _ => self.send(from, HELP),
        }
    }

    fn advert(&mut self, from: SocketAddr, name: &str, kind: &str, text: &str) {
        let Some(player) = self.players.get_mut(&from) else { return };
        if let Some(left) = player.pub_at.and_then(|t| PUB_COOLDOWN.checked_sub(t.elapsed())) {
            self.send(from, &format!("LINE info\t\tAttends encore {} s avant une nouvelle annonce", left.as_secs() + 1));
            return;
        }
        player.pub_at = Some(Instant::now());
        if kind == "pub" {
            self.broadcast(&format!("LINE pub\t[Pub] {name}\t{text}"));
            let mut ads = lines(&self.path("annonces.txt"));
            ads.insert(0, format!("{name}\t{text}"));
            ads.truncate(PUB_KEEP);
            write_lines(&self.path("annonces.txt"), &ads);
        } else {
            self.broadcast(&format!("LINE twt\t@{}\t{text}", name.replace(' ', "_")));
        }
    }

    fn local_now(&self) -> i64 {
        unix_now() + self.utc_offset * 3600
    }

    fn upcoming(&self) -> Vec<(i64, String, String)> {
        let mut list: Vec<(i64, String, String)> = lines(&self.path("evenements.txt"))
            .iter()
            .filter_map(|l| {
                let (when, title) = l.split_once('\t')?;
                Some((parse_when(when)?, when.to_string(), title.to_string()))
            })
            .collect();
        list.sort();
        list
    }

    fn save_events(&self, list: &[(i64, String, String)]) {
        let out: Vec<String> = list.iter().map(|(_, when, title)| format!("{when}\t{title}")).collect();
        write_lines(&self.path("evenements.txt"), &out);
    }

    fn info(&self, by: Option<SocketAddr>, text: &str) {
        match by {
            Some(addr) => self.send(addr, &format!("LINE info\t\t{text}")),
            None => println!("{text}"),
        }
    }

    fn events(&mut self, by: Option<SocketAddr>, arg: &str) {
        let staff = by.is_none_or(|a| self.staff_role(a).is_some());
        let mut list = self.upcoming();
        match word(arg, 0) {
            "add" if staff => {
                let when = format!("{} {}", word(arg, 1), word(arg, 2));
                let title: String = after_words(arg, 3).chars().filter(|c| !c.is_control()).take(CHAT_MAX).collect();
                if parse_when(&when).is_none_or(|t| t <= self.local_now()) || title.is_empty() || list.len() >= EVENT_MAX {
                    self.info(by, "Usage : /event add AAAA-MM-JJ HH:MM titre (date future, 10 max)");
                    return;
                }
                self.log(&format!("[staff] événement {when} {title}"));
                self.broadcast(&format!("LINE event\t[Événement]\t{title} : le {when}"));
                list.push((0, when, title));
                self.save_events(&list);
            }
            "del" if staff => {
                let Some(n) = word(arg, 1).parse::<usize>().ok().filter(|n| (1..=list.len()).contains(n)) else {
                    self.info(by, "Usage : /event del <numéro>");
                    return;
                };
                let (_, when, title) = list.remove(n - 1);
                self.info(by, &format!("Événement supprimé : {when} {title}"));
                self.save_events(&list);
            }
            _ if list.is_empty() => self.info(by, "Aucun événement prévu"),
            _ => {
                for (i, (_, when, title)) in list.iter().enumerate() {
                    self.info(by, &format!("{}. {when} : {title}", i + 1));
                }
            }
        }
    }

    fn start_events(&self) {
        let now = self.local_now();
        let (started, left): (Vec<_>, Vec<_>) = self.upcoming().into_iter().partition(|(t, ..)| *t <= now);
        if started.is_empty() {
            return;
        }
        for (_, _, title) in &started {
            self.broadcast(&format!("LINE event\t[Événement]\t{title} commence maintenant !"));
        }
        self.save_events(&left);
    }

    fn profile(&self, account: &str, name: &str) -> Option<Vec<String>> {
        lines(&self.path("profils.txt"))
            .into_iter()
            .map(|l| l.split('\t').map(str::to_string).collect::<Vec<_>>())
            .find(|f| f.len() >= 2 && f[0] == account && f[1] == name)
            .map(|mut f| {
                f.resize(4, String::new());
                f
            })
    }

    fn set_profile(&mut self, from: SocketAddr, name: &str, field: usize, text: &str, max: usize) {
        let Some(account) = self.players.get(&from).map(|p| p.account.clone()) else { return };
        let text: String = text.chars().filter(|c| !c.is_control()).take(max).collect();
        let mut all: Vec<String> = lines(&self.path("profils.txt"))
            .into_iter()
            .filter(|l| !(word(l, 0) == account && l.split('\t').nth(1) == Some(name)))
            .collect();
        let mut entry = self.profile(&account, name).unwrap_or_else(|| vec![account.clone(), name.to_string(), String::new(), String::new()]);
        entry[field] = text;
        all.push(entry.join("\t"));
        write_lines(&self.path("profils.txt"), &all);
        let label = if field == 2 { "Métier" } else { "Bio" };
        let shown = if entry[field].is_empty() { "effacé(e)" } else { entry[field].as_str() };
        self.send(from, &format!("LINE info\t\t{label} : {shown}"));
    }

    fn show_profile(&self, from: SocketAddr, arg: &str) {
        let target = word(arg, 0)
            .parse::<u32>()
            .ok()
            .and_then(|id| self.players.values().find(|p| p.id == id && p.character.is_some()));
        let Some(p) = target else {
            self.send(from, "LINE info\t\tUsage : /profil <id>");
            return;
        };
        let name = p.character.clone().unwrap_or_default();
        let f = self.profile(&p.account, &name).unwrap_or_else(|| vec![String::new(); 4]);
        let job = if f[2].is_empty() { "non renseigné" } else { &f[2] };
        let bio = if f[3].is_empty() { "aucune" } else { &f[3] };
        self.send(from, &format!("LINE info\t{name}\tMétier : {job} · Bio : {bio}"));
    }

    fn backup(&self) {
        let root = self.path("sauvegardes");
        let dir = root.join(&stamp()[..10]);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        for file in BACKUP_FILES {
            if self.path(file).exists() {
                let _ = std::fs::copy(self.path(file), dir.join(file));
            }
        }
        let mut days: Vec<PathBuf> = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir())
            .collect();
        days.sort();
        while days.len() > BACKUP_KEEP {
            let _ = std::fs::remove_dir_all(days.remove(0));
        }
    }

    fn news(&self, from: SocketAddr) {
        let mut text = String::new();
        for (_, when, title) in self.upcoming() {
            text.push_str(&format!("Événement · {when}\n{title}\n\n"));
        }
        for ad in lines(&self.path("annonces.txt")) {
            if let Some((name, ad)) = ad.split_once('\t') {
                text.push_str(&format!("Petite annonce · {name}\n{ad}\n\n"));
            }
        }
        text.push_str(&std::fs::read_to_string(self.path("actualites.txt")).unwrap_or_default());
        let mut end = text.len().min(NEWS_MAX);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.send(from, &format!("NEWS\n{}", &text[..end]));
    }

    fn voice(&self, from: SocketAddr, frame: &[u8]) {
        let Some(p) = self.players.get(&from).filter(|p| p.character.is_some() && frame.len() <= VOICE_MAX) else {
            return;
        };
        let mut packet = vec![0xFF, b'V'];
        packet.extend_from_slice(&p.id.to_le_bytes());
        packet.extend_from_slice(frame);
        for (addr, other) in &self.players {
            if *addr != from && other.character.is_some() && dist2(other.pos, p.pos) <= VOICE_M * VOICE_M {
                let _ = self.socket.send_to(&packet, addr);
            }
        }
    }

    fn near(&self, from: SocketAddr, message: &str) {
        let Some(origin) = self.players.get(&from).map(|p| p.pos) else { return };
        for (addr, p) in &self.players {
            if p.character.is_some() && dist2(p.pos, origin) <= NEAR_M * NEAR_M {
                self.send(*addr, message);
            }
        }
    }

    fn private(&self, from: SocketAddr, name: &str, arg: &str) {
        let text = after_words(arg, 1);
        let target = word(arg, 0)
            .parse::<u32>()
            .ok()
            .and_then(|id| self.players.iter().find(|(_, p)| p.id == id && p.character.is_some()));
        let Some((addr, p)) = target.filter(|_| !text.is_empty()) else {
            self.send(from, "LINE info\t\tUsage : /mp <id> <message>");
            return;
        };
        let to = p.character.clone().unwrap_or_default();
        self.send(*addr, &format!("LINE mp\t[MP] {name} → toi\t{text}"));
        self.send(from, &format!("LINE mp\t[MP] toi → {to}\t{text}"));
    }

    fn tune(&mut self, from: SocketAddr, arg: &str) {
        let freq: String = arg.chars().filter(|c| c.is_ascii_digit() || *c == '.').take(RADIO_MAX).collect();
        let Some(p) = self.players.get_mut(&from) else { return };
        p.radio = (!freq.is_empty()).then(|| freq.clone());
        let text = if freq.is_empty() { "Radio éteinte".to_string() } else { format!("Radio réglée sur {freq}") };
        self.send(from, &format!("LINE radio\t[Radio]\t{text}"));
    }

    fn radio(&self, from: SocketAddr, name: &str, text: &str) {
        let Some(freq) = self.players.get(&from).and_then(|p| p.radio.clone()) else {
            self.send(from, "LINE info\t\tAllume ta radio : /radio <fréquence>");
            return;
        };
        for (addr, p) in &self.players {
            if p.radio.as_ref() == Some(&freq) {
                self.send(*addr, &format!("LINE radio\t[{freq}] {name}\t{text}"));
            }
        }
    }

    fn role(&self, account: &str) -> Option<String> {
        lines(&self.path("staff.txt")).into_iter().find(|l| word(l, 0) == account).map(|l| word(&l, 1).to_string())
    }

    fn staff_role(&self, from: SocketAddr) -> Option<String> {
        self.players.get(&from).and_then(|p| self.role(&p.account))
    }

    fn reply(&self, by: Option<SocketAddr>, text: &str) {
        match by {
            Some(addr) => self.send(addr, &format!("LINE staff\t[Staff]\t{text}")),
            None => println!("{text}"),
        }
    }

    fn admin(&mut self, by: Option<SocketAddr>, cmd: &str, arg: &str) -> bool {
        let who = by.and_then(|a| self.players.get(&a)).map_or("console".to_string(), |p| p.account.clone());
        let (first, tail) = (word(arg, 0).to_string(), after_words(arg, 1).to_string());
        match cmd {
            "kick" | "ban" => {
                let target = first
                    .parse::<u32>()
                    .ok()
                    .and_then(|id| self.players.iter().find(|(_, p)| p.id == id))
                    .map(|(a, p)| (*a, p.account.clone()));
                let Some((addr, account)) = target else {
                    self.reply(by, &format!("Usage : /{cmd} <id> [raison]"));
                    return true;
                };
                let reason = if tail.is_empty() { "aucune raison".to_string() } else { tail };
                if cmd == "ban" {
                    let mut bans = lines(&self.path("bans.txt"));
                    bans.push(format!("{account}\t{}\t{reason}", addr.ip()));
                    write_lines(&self.path("bans.txt"), &bans);
                    self.send(addr, &format!("DENIED Banni : {reason}"));
                } else {
                    self.kicked.insert(addr.ip(), Instant::now());
                    self.send(addr, "KICKED");
                }
                let done = if cmd == "ban" { "banni" } else { "expulsé" };
                self.log(&format!("[staff] {who} : {account} {done} ({reason})"));
                self.broadcast(&format!("LINE staff\t[Staff]\t{account} a été {done} ({reason})"));
                self.leave(addr);
            }
            "unban" => {
                let mut bans = lines(&self.path("bans.txt"));
                let before = bans.len();
                bans.retain(|l| word(l, 0) != first && word(l, 1) != first);
                write_lines(&self.path("bans.txt"), &bans);
                self.log(&format!("[staff] {who} : unban {first}"));
                self.reply(by, &format!("{} ban(s) retiré(s) pour {first}", before - bans.len()));
            }
            "wl" => {
                let mut list = lines(&self.path("whitelist.txt"));
                let account = clean_name(&tail);
                match first.as_str() {
                    "add" if !tail.is_empty() => {
                        if !list.iter().any(|l| word(l, 0) == account) {
                            list.push(account.clone());
                        }
                    }
                    "del" if !tail.is_empty() => list.retain(|l| word(l, 0) != account),
                    _ => {
                        self.reply(by, &format!("Whitelist ({}) : {}", list.len(), list.join(", ")));
                        return true;
                    }
                }
                write_lines(&self.path("whitelist.txt"), &list);
                self.log(&format!("[staff] {who} : wl {first} {account}"));
                self.reply(by, &format!("Whitelist : {first} {account} ({} compte(s))", list.len()));
            }
            "annonce" if !arg.is_empty() => {
                let old = std::fs::read_to_string(self.path("actualites.txt")).unwrap_or_default();
                let _ = std::fs::write(self.path("actualites.txt"), format!("{} | Annonce du staff\n{arg}\n\n{old}", &stamp()[..10]));
                self.log(&format!("[staff] {who} : annonce {arg}"));
                self.broadcast(&format!("LINE staff\t[Annonce]\t{arg}"));
            }
            "heure" => {
                let parsed = first.split_once(':').and_then(|(h, m)| {
                    Some((
                        h.parse::<i64>().ok().filter(|h| (0..24).contains(h))?,
                        m.parse::<i64>().ok().filter(|m| (0..60).contains(m))?,
                    ))
                });
                let Some((h, m)) = parsed else {
                    self.reply(by, "Usage : /heure HH:MM");
                    return true;
                };
                self.set_clock(self.game_time().div_euclid(86400) * 86400 + h * 3600 + m * 60);
                self.log(&format!("[staff] {who} : heure {h:02}:{m:02}"));
                self.broadcast(&format!("LINE staff\t[Staff]\tHeure réglée sur {h:02}:{m:02}"));
            }
            "date" => {
                let parts: Vec<u32> = first.split('-').filter_map(|p| p.parse().ok()).collect();
                let valid = matches!(parts[..], [y, m, d] if first.len() == 10 && (1970..=2999).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m));
                if !valid {
                    self.reply(by, "Usage : /date AAAA-MM-JJ");
                    return true;
                }
                let day = days_from_civil(parts[0].into(), parts[1].into(), parts[2].into());
                self.set_clock(day * 86400 + self.game_time().rem_euclid(86400));
                self.log(&format!("[staff] {who} : date {first}"));
                self.broadcast(&format!("LINE staff\t[Staff]\tDate réglée sur {first}"));
            }
            "event" => self.events(by, arg),
            _ => return false,
        }
        true
    }

    fn game_time(&self) -> i64 {
        (self.clock + self.clock_at.elapsed().as_secs_f64() * self.game_rate) as i64
    }

    fn set_clock(&mut self, secs: i64) {
        self.clock = secs as f64;
        self.clock_at = Instant::now();
        self.save_clock();
        self.send_clock();
    }

    fn save_clock(&self) {
        let _ = std::fs::write(self.path("horloge.txt"), self.game_time().to_string());
    }

    fn send_clock(&self) {
        let message = format!("TIME {}", self.game_time());
        for (addr, p) in &self.players {
            if p.character.is_some() {
                self.send(*addr, &message);
            }
        }
    }

    fn chars(&self, to: SocketAddr, account: &str) {
        let list: Vec<String> = self
            .saved
            .get(account)
            .into_iter()
            .flat_map(|slots| slots.iter().enumerate())
            .filter_map(|(i, c)| {
                let c = c.as_ref()?;
                let job = self.profile(account, &format!("{} {}", c.first, c.last)).map(|f| f[2].clone()).unwrap_or_default();
                Some(format!("{i}\t{}\t{}\t{}\t{}\t{job}", c.first, c.last, c.birth, c.sex))
            })
            .collect();
        self.send(to, &format!("CHARS {}", list.join(";")));
    }

    fn save(&self) {
        let mut out = String::new();
        for (account, slots) in &self.saved {
            for (i, c) in slots.iter().enumerate() {
                if let Some(c) = c {
                    out.push_str(&format!("{account}\t{i}\t{}\t{}\t{}\t{}\n", c.first, c.last, c.birth, c.sex));
                }
            }
        }
        if let Err(e) = std::fs::write(self.path("personnages.txt"), out) {
            eprintln!("sauvegarde impossible : {e}");
        }
    }

    fn in_menu(&self, from: SocketAddr) -> Option<String> {
        self.players.get(&from).filter(|p| p.character.is_none()).map(|p| p.account.clone())
    }

    fn create(&mut self, from: SocketAddr, rest: &str) {
        let Some(account) = self.in_menu(from) else { return };
        let fields: Vec<&str> = rest.split('\t').collect();
        let Some((slot, character)) = fields
            .split_first()
            .and_then(|(slot, rest)| Some((slot.parse::<usize>().ok().filter(|s| *s < SLOTS)?, parse_character(rest)?)))
        else {
            self.send(from, "ERR Identité refusée par le serveur");
            return;
        };
        let slots = self.saved.entry(account.clone()).or_default();
        if slots[slot].is_some() {
            self.send(from, "ERR Emplacement déjà utilisé");
            return;
        }
        let line = format!("* {account} crée {} {}", character.first, character.last);
        slots[slot] = Some(character);
        self.log(&line);
        self.save();
        self.chars(from, &account);
    }

    fn delete(&mut self, from: SocketAddr, rest: &str) {
        let Some(account) = self.in_menu(from) else { return };
        let Ok(slot) = rest.parse::<usize>() else { return };
        if let Some(c) = self.saved.get_mut(&account).and_then(|s| s.get_mut(slot)).and_then(Option::take) {
            self.log(&format!("* {account} supprime {} {}", c.first, c.last));
            self.save();
        }
        self.chars(from, &account);
    }

    fn play(&mut self, from: SocketAddr, rest: &str) {
        let Some(account) = self.in_menu(from) else { return };
        let Some(c) = rest
            .parse::<usize>()
            .ok()
            .and_then(|slot| self.saved.get(&account)?.get(slot)?.clone())
        else {
            self.send(from, "ERR Personnage introuvable");
            return;
        };
        let name = format!("{} {}", c.first, c.last);
        self.broadcast(&format!("JOIN {name}"));
        self.log(&format!("> {account} joue {name}"));
        if let Some(player) = self.players.get_mut(&from) {
            player.character = Some(name.clone());
        }
        self.send(from, &format!("PLAYING {name}"));
        if let Some((_, when, title)) = self.upcoming().into_iter().next() {
            self.send(from, &format!("LINE event\t[Événement]\tProchain : {title}, le {when}"));
        }
    }

    fn refused(&self, account: &str, token: &str, ip: IpAddr) -> Option<String> {
        let ip = ip.to_string();
        if let Some(ban) = lines(&self.path("bans.txt")).into_iter().find(|l| word(l, 0) == account || word(l, 1) == ip) {
            return Some(format!("Banni : {}", after_words(&ban, 2)));
        }
        let whitelist = lines(&self.path("whitelist.txt"));
        if !whitelist.is_empty() && !whitelist.iter().any(|l| word(l, 0) == account) {
            return Some("Tu n'es pas sur la whitelist de ce serveur".to_string());
        }
        if token.len() < TOKEN_MIN {
            return Some("Client trop ancien, mets Belvedere à jour".to_string());
        }
        if self.tokens.get(account).is_some_and(|t| t != token) {
            return Some("Ce nom est déjà pris par un autre joueur".to_string());
        }
        if self.players.values().any(|p| p.account == account) {
            return Some("Ce compte est déjà connecté".to_string());
        }
        None
    }

    fn hello(&mut self, from: SocketAddr, rest: &str) {
        if let Some(player) = self.players.get_mut(&from) {
            player.seen = Instant::now();
            let (id, account) = (player.id, player.account.clone());
            self.send(from, &format!("WELCOME {id} {MAX_PLAYERS}"));
            self.chars(from, &account);
            return;
        }
        if self.kicked.get(&from.ip()).is_some_and(|t| t.elapsed() < KICK_BAN) {
            self.send(from, "KICKED");
            return;
        }
        let (raw_name, token) = rest.split_once('\t').unwrap_or((rest, ""));
        let account = clean_name(raw_name);
        let token: String = token.chars().filter(char::is_ascii_alphanumeric).take(TOKEN_MAX).collect();
        if let Some(reason) = self.refused(&account, &token, from.ip()) {
            self.send(from, &format!("DENIED {reason}"));
            return;
        }
        if self.players.len() >= MAX_PLAYERS {
            self.send(from, "FULL");
            return;
        }
        if !self.tokens.contains_key(&account) {
            self.tokens.insert(account.clone(), token);
            let list: Vec<String> = self.tokens.iter().map(|(a, t)| format!("{a}\t{t}")).collect();
            write_lines(&self.path("comptes.txt"), &list);
        }
        let id = self.next_id;
        self.next_id += 1;
        let role = self.role(&account).map(|r| format!(" [{r}]")).unwrap_or_default();
        self.log(&format!("+ {account}{role} ({from}) id {id}, {}/{MAX_PLAYERS}", self.players.len() + 1));
        self.send(from, &format!("WELCOME {id} {MAX_PLAYERS}"));
        self.chars(from, &account);
        self.players
            .insert(from, Player { id, account, character: None, pos: [0.0; 3], seen: Instant::now(), radio: None, pub_at: None });
    }

    fn leave(&mut self, from: SocketAddr) {
        if let Some(player) = self.players.remove(&from) {
            self.log(&format!("- {} ({from}), {}/{MAX_PLAYERS}", player.account, self.players.len()));
            if let Some(name) = player.character {
                self.broadcast(&format!("LEAVE {name}"));
            }
        }
    }

    fn pong(&self, from: SocketAddr) {
        let mut reply = format!("PONG {} {MAX_PLAYERS} {}", self.players.len(), self.name);
        if let Some(country) = &self.country {
            reply.push_str(&format!("\npays\t{country}"));
        }
        for player in self.players.values() {
            let name = player.character.clone().unwrap_or_else(|| format!("{} (menu)", player.account));
            reply.push_str(&format!("\n{}\t{name}", player.id));
        }
        self.send(from, &reply);
    }

    fn text_file(&self, from: SocketAddr, verb: &str, file: &str) {
        let text = std::fs::read_to_string(self.path(file)).unwrap_or_default();
        let mut end = text.len().min(NEWS_MAX);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.send(from, &format!("{verb}\n{}", &text[..end]));
    }

    fn command(&mut self, line: &str) {
        let line = line.trim();
        let (verb, rest) = (word(line, 0).to_string(), after_words(line, 1).to_string());
        if verb == "list" {
            for p in self.players.values() {
                let role = self.role(&p.account).unwrap_or_default();
                println!("{} {} {} {role}", p.id, p.account, p.character.as_deref().unwrap_or("(menu)"));
            }
        } else if !verb.is_empty() && !self.admin(None, &verb, &rest) {
            println!("Commandes : list, kick <id> [raison], ban <id> [raison], unban <compte|ip>, wl [add|del <compte>], annonce <texte>, heure HH:MM, date AAAA-MM-JJ, event [add AAAA-MM-JJ HH:MM titre | del <n>]");
        }
    }

    fn drop_silent(&mut self) {
        let gone: Vec<SocketAddr> =
            self.players.iter().filter(|(_, p)| p.seen.elapsed() > TIMEOUT).map(|(a, _)| *a).collect();
        for addr in gone {
            self.leave(addr);
        }
    }

    fn state(&self) {
        let list: Vec<String> = self
            .players
            .values()
            .filter_map(|p| {
                let name = p.character.as_ref()?;
                Some(format!("{}\t{name}\t{:.1}\t{:.1}\t{:.1}", p.id, p.pos[0], p.pos[1], p.pos[2]))
            })
            .collect();
        self.broadcast(&format!("STATE {}", list.join(";")));
    }
}

fn main() {
    let bind = std::env::args().nth(1).unwrap_or_else(|| "0.0.0.0:30120".to_string());
    let socket = UdpSocket::bind(&bind).unwrap_or_else(|e| {
        eprintln!("impossible d'ouvrir {bind} : {e}");
        std::process::exit(1);
    });
    socket.set_read_timeout(Some(Duration::from_millis(20))).expect("read timeout");
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let name = ini(&dir.join("serveur.ini"), "name").unwrap_or_else(|| "Serveur RP".to_string());
    let minute_ms = ini(&dir.join("serveur.ini"), "minute_ms").and_then(|v| v.parse::<f64>().ok()).filter(|v| *v >= 100.0).unwrap_or(2000.0);
    let utc_offset = ini(&dir.join("serveur.ini"), "utc_offset").and_then(|v| v.parse::<i64>().ok()).filter(|v| (-12..=14).contains(v)).unwrap_or(1);
    let country = ini(&dir.join("serveur.ini"), "country").map(|c| c.to_uppercase()).filter(|c| c.len() == 2 && c.chars().all(|c| c.is_ascii_alphabetic()));
    let clock = std::fs::read_to_string(dir.join("horloge.txt"))
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or_else(|| unix_now().div_euclid(86400) * 86400 + 12 * 3600);
    println!("{name} sur {bind} ({MAX_PLAYERS} joueurs max). Ctrl+C pour arreter.");
    let saved = load(&dir.join("personnages.txt"));
    let tokens = lines(&dir.join("comptes.txt"))
        .iter()
        .map(|l| (word(l, 0).to_string(), word(l, 1).to_string()))
        .collect();
    println!("{} compte(s) charge(s) depuis {}", saved.len(), dir.display());
    let mut server = Server {
        socket,
        players: HashMap::new(),
        next_id: 1,
        saved,
        dir,
        name,
        tokens,
        kicked: HashMap::new(),
        clock: clock as f64,
        clock_at: Instant::now(),
        game_rate: 60_000.0 / minute_ms,
        utc_offset,
        country,
    };
    server.backup();
    let (commands, typed) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if commands.send(line).is_err() {
                break;
            }
        }
    });
    let mut last_state = Instant::now();
    let (mut last_clock, mut clock_ticks, mut last_backup) = (Instant::now(), 0u32, Instant::now());
    let mut buf = [0u8; 2048];
    loop {
        while let Ok(line) = typed.try_recv() {
            server.command(&line);
        }
        match server.socket.recv_from(&mut buf) {
            Ok((n, from)) if n > 2 && buf[0] == 0xFF && buf[1] == b'V' => server.voice(from, &buf[2..n]),
            Ok((n, from)) => {
                if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                    server.handle(from, text.trim_end());
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => {}
        }
        server.drop_silent();
        if last_state.elapsed() >= STATE_EVERY {
            last_state = Instant::now();
            server.state();
        }
        if last_clock.elapsed() >= CLOCK_EVERY {
            last_clock = Instant::now();
            server.send_clock();
            clock_ticks += 1;
            server.start_events();
            if clock_ticks % CLOCK_SAVE_TICKS == 0 {
                server.save_clock();
            }
            if last_backup.elapsed() >= BACKUP_EVERY {
                last_backup = Instant::now();
                server.backup();
            }
        }
    }
}
