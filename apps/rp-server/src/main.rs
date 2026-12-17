use std::collections::HashMap;
use std::io::{BufRead, ErrorKind};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const MAX_PLAYERS: usize = 4;
const TIMEOUT: Duration = Duration::from_secs(5);
const STATE_EVERY: Duration = Duration::from_millis(100);
const NAME_MAX: usize = 24;
const CHAT_MAX: usize = 120;
const SLOTS: usize = 3;
const PART_MAX: usize = 20;
const KICK_BAN: Duration = Duration::from_secs(300);
const NEWS_MAX: usize = 1400;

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
}

struct Server {
    socket: UdpSocket,
    players: HashMap<SocketAddr, Player>,
    next_id: u32,
    saved: HashMap<String, [Option<Character>; SLOTS]>,
    file: PathBuf,
    news: PathBuf,
    kicked: HashMap<IpAddr, Instant>,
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

fn load(file: &PathBuf) -> HashMap<String, [Option<Character>; SLOTS]> {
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

impl Server {
    fn send(&self, to: SocketAddr, message: &str) {
        let _ = self.socket.send_to(message.as_bytes(), to);
    }

    fn broadcast(&self, message: &str) {
        for addr in self.players.keys() {
            self.send(*addr, message);
        }
    }

    fn handle(&mut self, from: SocketAddr, text: &str) {
        let (verb, rest) = text.split_once(' ').unwrap_or((text, ""));
        match verb {
            "HELLO" => self.hello(from, rest),
            "PING" => self.pong(from),
            "NEWS" => self.news(from),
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
            "CHAT" => {
                let Some(player) = self.players.get_mut(&from) else { return };
                player.seen = Instant::now();
                let message: String = rest.trim().chars().filter(|c| !c.is_control()).take(CHAT_MAX).collect();
                let Some(name) = player.character.clone() else { return };
                if message.is_empty() {
                    return;
                }
                println!("[chat] {name}: {message}");
                self.broadcast(&format!("CHAT {name}\t{message}"));
            }
            "CREATE" => self.create(from, rest),
            "DELETE" => self.delete(from, rest),
            "PLAY" => self.play(from, rest),
            "BYE" => self.leave(from),
            _ => {}
        }
    }

    fn chars(&self, to: SocketAddr, account: &str) {
        let list: Vec<String> = self
            .saved
            .get(account)
            .into_iter()
            .flat_map(|slots| slots.iter().enumerate())
            .filter_map(|(i, c)| c.as_ref().map(|c| format!("{i}\t{}\t{}\t{}\t{}", c.first, c.last, c.birth, c.sex)))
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
        if let Err(e) = std::fs::write(&self.file, out) {
            eprintln!("sauvegarde impossible ({}) : {e}", self.file.display());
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
        println!("* {account} crée {} {}", character.first, character.last);
        slots[slot] = Some(character);
        self.save();
        self.chars(from, &account);
    }

    fn delete(&mut self, from: SocketAddr, rest: &str) {
        let Some(account) = self.in_menu(from) else { return };
        let Ok(slot) = rest.parse::<usize>() else { return };
        if let Some(c) = self.saved.get_mut(&account).and_then(|s| s.get_mut(slot)).and_then(Option::take) {
            println!("* {account} supprime {} {}", c.first, c.last);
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
        println!("> {account} joue {name}");
        if let Some(player) = self.players.get_mut(&from) {
            player.character = Some(name.clone());
        }
        self.send(from, &format!("PLAYING {name}"));
    }

    fn hello(&mut self, from: SocketAddr, raw_name: &str) {
        if let Some(player) = self.players.get_mut(&from) {
            player.seen = Instant::now();
            let (id, account) = (player.id, player.account.clone());
            self.send(from, &format!("WELCOME {id}"));
            self.chars(from, &account);
            return;
        }
        if self.kicked.get(&from.ip()).is_some_and(|t| t.elapsed() < KICK_BAN) {
            self.send(from, "KICKED");
            return;
        }
        if self.players.len() >= MAX_PLAYERS {
            self.send(from, "FULL");
            return;
        }
        let account = clean_name(raw_name);
        let id = self.next_id;
        self.next_id += 1;
        println!("+ {account} ({from}) id {id}, {}/{MAX_PLAYERS}", self.players.len() + 1);
        self.send(from, &format!("WELCOME {id}"));
        self.chars(from, &account);
        self.players.insert(from, Player { id, account, character: None, pos: [0.0; 3], seen: Instant::now() });
    }

    fn leave(&mut self, from: SocketAddr) {
        if let Some(player) = self.players.remove(&from) {
            println!("- {} ({from}), {}/{MAX_PLAYERS}", player.account, self.players.len());
            if let Some(name) = player.character {
                self.broadcast(&format!("LEAVE {name}"));
            }
        }
    }

    fn pong(&self, from: SocketAddr) {
        let mut reply = format!("PONG {} {MAX_PLAYERS}", self.players.len());
        for player in self.players.values() {
            let name = player.character.clone().unwrap_or_else(|| format!("{} (menu)", player.account));
            reply.push_str(&format!("\n{}\t{name}", player.id));
        }
        self.send(from, &reply);
    }

    fn news(&self, from: SocketAddr) {
        let text = std::fs::read_to_string(&self.news).unwrap_or_default();
        let mut end = text.len().min(NEWS_MAX);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.send(from, &format!("NEWS\n{}", &text[..end]));
    }

    fn command(&mut self, line: &str) {
        let (verb, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        match verb {
            "kick" => {
                let Ok(id) = rest.trim().parse::<u32>() else { return };
                let Some(addr) = self.players.iter().find(|(_, p)| p.id == id).map(|(a, _)| *a) else {
                    println!("joueur {id} introuvable");
                    return;
                };
                self.send(addr, "KICKED");
                self.kicked.insert(addr.ip(), Instant::now());
                println!("expulsion du joueur {id}");
                self.leave(addr);
            }
            "list" => {
                for p in self.players.values() {
                    println!("{} {} {}", p.id, p.account, p.character.as_deref().unwrap_or("(menu)"));
                }
            }
            _ => {}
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
                Some(format!("{}\t{name}\t{:.2}\t{:.2}\t{:.2}", p.id, p.pos[0], p.pos[1], p.pos[2]))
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
    println!("Serveur RP sur {bind} ({MAX_PLAYERS} joueurs max). Ctrl+C pour arreter.");
    let file = std::env::current_exe()
        .map(|exe| exe.with_file_name("personnages.txt"))
        .unwrap_or_else(|_| PathBuf::from("personnages.txt"));
    let saved = load(&file);
    println!("{} compte(s) charge(s) depuis {}", saved.len(), file.display());
    let news = file.with_file_name("actualites.txt");
    let mut server = Server { socket, players: HashMap::new(), next_id: 1, saved, file, news, kicked: HashMap::new() };
    let (commands, typed) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if commands.send(line).is_err() {
                break;
            }
        }
    });
    let mut last_state = Instant::now();
    let mut buf = [0u8; 2048];
    loop {
        while let Ok(line) = typed.try_recv() {
            server.command(&line);
        }
        match server.socket.recv_from(&mut buf) {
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
    }
}
