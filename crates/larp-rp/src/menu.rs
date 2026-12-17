use super::*;

const BLACK: Rgba = Rgba::hex(0x000000);
const PANEL: Rgba = Rgba::hex(0x141416).with_alpha(184);
const CARD: Rgba = Rgba::hex(0x080A10).with_alpha(158);
const CARD_ACTIVE: Rgba = Rgba::hex(0x080A10).with_alpha(214);
const FIELD: Rgba = Rgba::hex(0x000000).with_alpha(89);
const LINE: Rgba = WHITE.with_alpha(36);
const SOFT: Rgba = WHITE.with_alpha(184);
const VERRE: Rgba = WHITE.with_alpha(20);
const DANGER_TEXT: Rgba = Rgba::hex(0xFF7A82);
const ERROR_TEXT: Rgba = Rgba::hex(0xFF8A93);

pub(super) fn key_down(vk: usize, lparam: isize) {
    let mut s = lock();
    match s.screen {
        Screen::Select => select_key(&mut s, vk),
        Screen::Create => create_key(&mut s, vk, lparam),
        Screen::Connecting | Screen::Playing => {}
    }
}

fn select_key(s: &mut State, vk: usize) {
    match vk {
        VK_LEFT => {
            s.chosen = (s.chosen + SLOTS - 1) % SLOTS;
            s.confirm_delete = false;
        }
        VK_RIGHT => {
            s.chosen = (s.chosen + 1) % SLOTS;
            s.confirm_delete = false;
        }
        VK_RETURN => {
            if s.chars[s.chosen].is_some() {
                let slot = s.chosen;
                s.outbox.push(format!("PLAY {slot}"));
            } else {
                s.form = Form::new();
                set_screen(s, Screen::Create);
            }
        }
        VK_DELETE if s.chars[s.chosen].is_some() => {
            if s.confirm_delete {
                let slot = s.chosen;
                s.outbox.push(format!("DELETE {slot}"));
                s.confirm_delete = false;
            } else {
                s.confirm_delete = true;
            }
        }
        _ => {}
    }
}

fn create_key(s: &mut State, vk: usize, lparam: isize) {
    match vk {
        VK_ESCAPE => set_screen(s, Screen::Select),
        VK_TAB | VK_DOWN => s.form.field = (s.form.field + 1) % 4,
        VK_UP => s.form.field = (s.form.field + 3) % 4,
        VK_LEFT | VK_RIGHT if s.form.field == 3 => s.form.female = vk == VK_RIGHT,
        VK_BACK => {
            match s.form.field {
                0 => s.form.first.pop(),
                1 => s.form.last.pop(),
                2 => s.form.birth.pop(),
                _ => None,
            };
        }
        VK_RETURN => match checked(&s.form) {
            Ok((first, last, birth)) => {
                let sex = if s.form.female { 'f' } else { 'm' };
                let slot = s.chosen;
                s.error = None;
                s.outbox.push(format!("CREATE {slot}\t{first}\t{last}\t{birth}\t{sex}"));
            }
            Err(e) => s.error = Some(e.to_string()),
        },
        _ => {
            for c in typed(vk, lparam) {
                let form = &mut s.form;
                match form.field {
                    0 if name_char(c) && form.first.chars().count() < PART_MAX => form.first.push(c),
                    1 if name_char(c) && form.last.chars().count() < PART_MAX => form.last.push(c),
                    2 if c.is_ascii_digit() && form.birth.len() < 8 => form.birth.push(c),
                    _ => {}
                }
            }
        }
    }
}

fn name_char(c: char) -> bool {
    c.is_alphabetic() || c == '-' || c == '\'' || c == ' '
}

fn capitalized(raw: &str) -> String {
    let mut chars = raw.trim().chars();
    chars.next().map(|f| f.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn checked(form: &Form) -> Result<(String, String, String), &'static str> {
    let (first, last) = (capitalized(&form.first), capitalized(&form.last));
    if !(2..=PART_MAX).contains(&first.chars().count()) {
        return Err("Le prénom doit faire entre 2 et 20 lettres");
    }
    if !(2..=PART_MAX).contains(&last.chars().count()) {
        return Err("Le nom doit faire entre 2 et 20 lettres");
    }
    let b = &form.birth;
    let bad = "Date de naissance invalide (JJ/MM/AAAA)";
    if b.len() != 8 {
        return Err(bad);
    }
    let (d, m, y): (u32, u32, u32) = (b[0..2].parse().map_err(|_| bad)?, b[2..4].parse().map_err(|_| bad)?, b[4..8].parse().map_err(|_| bad)?);
    if !(1900..=2010).contains(&y) || !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return Err(bad);
    }
    Ok((first, last, format!("{y:04}-{m:02}-{d:02}")))
}

fn born(c: &Character) -> String {
    let mut parts = c.birth.split('-');
    let (y, m, d) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let word = if c.sex == 'f' { "Née" } else { "Né" };
    format!("{word} le {d}/{m}/{y}")
}

fn initials(c: &Character) -> String {
    c.first.chars().take(1).chain(c.last.chars().take(1)).flat_map(char::to_uppercase).collect()
}

fn mid_base(tok: TypeToken, mid: f32) -> f32 {
    mid + tok.size * 0.36
}

fn centered(p: &mut Painter, s: &str, cx: f32, baseline: f32, tok: TypeToken, color: Rgba) {
    let w = p.measure(s, tok, false);
    p.text(s, cx - w * 0.5, baseline, tok, color, false);
}

fn shade(p: &mut Painter, y: f32, w: f32, h: f32, from: u8, to: u8) {
    let steps = 12;
    for i in 0..steps {
        let t = i as f32 / (steps - 1) as f32;
        let alpha = (from as f32 + (to as f32 - from as f32) * t) as u8;
        let band = h / steps as f32;
        p.rect(Rect::new(0.0, y + band * i as f32, w, band + 0.5), BLACK.with_alpha(alpha), 0.0);
    }
}

fn pill(p: &mut Painter, label: &str, cx: f32, mid: f32, vh: f32, accent: bool) {
    let tok = token(1.0 * vh, true);
    let w = p.measure(label, tok, false) + 1.6 * vh;
    let h = 1.9 * vh;
    let r = Rect::new(cx - w * 0.5, mid - h * 0.5, w, h);
    let (edge, fill) = if accent { (ACCENT.with_alpha(140), ACCENT.with_alpha(64)) } else { (LINE, VERRE) };
    bordered(p, r, h * 0.5, 0.1 * vh, edge, fill);
    centered(p, label, cx, mid_base(tok, mid), tok, if accent { WHITE } else { SOFT });
}

fn button(p: &mut Painter, label: &str, x: f32, mid: f32, vh: f32, edge: Rgba, fill: Rgba, color: Rgba) -> f32 {
    let tok = token(1.35 * vh, true);
    let w = p.measure(label, tok, false) + 4.0 * vh;
    let h = 4.2 * vh;
    bordered(p, Rect::new(x, mid - h * 0.5, w, h), 1.0 * vh, 0.1 * vh, edge, fill);
    p.text(label, x + 2.0 * vh, mid_base(tok, mid), tok, color, false);
    w
}

fn button_width(p: &mut Painter, label: &str, vh: f32) -> f32 {
    p.measure(label, token(1.35 * vh, true), false) + 4.0 * vh
}

fn hints(p: &mut Painter, keys: &[(&str, &str)], x: f32, mid: f32, vh: f32, right_aligned: bool) {
    let key_tok = token(1.05 * vh, true);
    let label_tok = token(1.15 * vh, false);
    let (pad, kh, gap, group_gap) = (0.7 * vh, 2.3 * vh, 0.6 * vh, 2.2 * vh);
    let widths: Vec<(Vec<f32>, f32)> = keys
        .iter()
        .map(|(key, label)| {
            let caps = key.split(' ').map(|k| (p.measure(k, key_tok, false) + pad * 2.0).max(2.6 * vh)).collect();
            (caps, p.measure(label, label_tok, false))
        })
        .collect();
    let total: f32 = widths
        .iter()
        .map(|(caps, lw)| caps.iter().map(|c| c + 0.4 * vh).sum::<f32>() + gap + lw)
        .sum::<f32>()
        + group_gap * (keys.len().saturating_sub(1)) as f32;
    let mut cx = if right_aligned { x - total } else { x };
    for ((key, label), (caps, lw)) in keys.iter().zip(&widths) {
        for (k, cw) in key.split(' ').zip(caps) {
            bordered(p, Rect::new(cx, mid - kh * 0.5, *cw, kh), 0.5 * vh, 0.1 * vh, LINE, VERRE);
            centered(p, k, cx + cw * 0.5, mid_base(key_tok, mid), key_tok, WHITE);
            cx += cw + 0.4 * vh;
        }
        cx += gap - 0.4 * vh;
        p.text(label, cx, mid_base(label_tok, mid), label_tok, MUTED, false);
        cx += lw + group_gap;
    }
}

pub(super) fn select(p: &mut Painter, s: &State, w: f32, h: f32, vh: f32) {
    p.rect(Rect::new(0.0, 0.0, w, h), BLACK.with_alpha(90), 0.0);
    shade(p, 0.0, w, 20.0 * vh, 140, 0);
    shade(p, h - 38.0 * vh, w, 38.0 * vh, 0, 205);

    let x = 5.0 * vh;
    spaced(p, "KYZAR RP", x, 5.6 * vh, token(1.05 * vh, true), ACCENT, 0.22 * vh);
    p.text("Choisis ton personnage", x, 9.4 * vh, token(2.6 * vh, true), WHITE, false);
    let count = s.chars.iter().flatten().count();
    let plural = if count > 1 { "s" } else { "" };
    p.text(&format!("{count} / {SLOTS} personnage{plural}"), x, 11.8 * vh, token(1.25 * vh, false), SOFT, false);

    let (cw, ch, gap) = (24.0 * vh, 34.0 * vh, 3.0 * vh);
    let x0 = (w - (cw * SLOTS as f32 + gap * (SLOTS - 1) as f32)) * 0.5;
    let y0 = h * 0.5 - ch * 0.5 - 4.0 * vh;
    for (i, slot) in s.chars.iter().enumerate() {
        let active = i == s.chosen;
        let r = Rect::new(x0 + i as f32 * (cw + gap), y0 - if active { 0.8 * vh } else { 0.0 }, cw, ch);
        if active {
            let g = 0.7 * vh;
            p.rect(Rect::new(r.x - g, r.y - g, r.w + 2.0 * g, r.h + 2.0 * g), ACCENT.with_alpha(46), 1.2 * vh + g);
            bordered(p, r, 1.2 * vh, 0.15 * vh, ACCENT.with_alpha(204), CARD_ACTIVE);
        } else {
            bordered(p, r, 1.2 * vh, 0.1 * vh, LINE, CARD);
        }
        p.set_opacity(if active { 1.0 } else { 0.7 });
        let cx = r.x + cw * 0.5;
        let d = 9.0 * vh;
        let circle = Rect::new(cx - d * 0.5, r.y + 5.0 * vh, d, d);
        match slot {
            Some(c) => {
                if active {
                    p.rect(circle, ACCENT, d * 0.5);
                } else {
                    bordered(p, circle, d * 0.5, 0.12 * vh, LINE, VERRE);
                }
                let tok = token(3.0 * vh, true);
                centered(p, &initials(c), cx, mid_base(tok, circle.y + d * 0.5), tok, WHITE);
                let name_tok = token(2.1 * vh, true);
                let first = fit(p, &c.first, name_tok, cw - 3.0 * vh);
                centered(p, &first, cx, r.y + 19.5 * vh, name_tok, WHITE);
                let last_tok = token(1.3 * vh, true);
                let last = fit(p, &c.last.to_uppercase(), last_tok, cw - 3.0 * vh);
                centered(p, &last, cx, r.y + 22.2 * vh, last_tok, if active { ACCENT } else { SOFT });
                pill(p, if c.sex == 'f' { "Femme" } else { "Homme" }, cx, r.y + 26.4 * vh, vh, active);
                centered(p, &born(c), cx, r.y + 30.6 * vh, token(1.15 * vh, false), MUTED);
            }
            None => {
                let ring = if active { ACCENT } else { WHITE.with_alpha(90) };
                let fill = if active { ACCENT } else { CARD };
                bordered(p, circle, d * 0.5, 0.15 * vh, ring, fill);
                let tok = token(3.4 * vh, false);
                centered(p, "+", cx, mid_base(tok, circle.y + d * 0.5), tok, WHITE);
                centered(p, "Nouveau personnage", cx, r.y + 20.5 * vh, token(1.6 * vh, true), WHITE);
                centered(p, "Emplacement libre", cx, r.y + 23.4 * vh, token(1.15 * vh, false), MUTED);
            }
        }
        p.set_opacity(1.0);
    }

    let (name, sub) = match &s.chars[s.chosen] {
        Some(c) => (format!("{} {}", c.first, c.last), born(c)),
        None => ("Emplacement libre".to_string(), "Crée une nouvelle identité".to_string()),
    };
    let name_tok = token(1.9 * vh, true);
    let sub_tok = token(1.25 * vh, false);
    let info_w = p.measure(&name, name_tok, false).max(p.measure(&sub, sub_tok, false));
    let filled = s.chars[s.chosen].is_some();
    let play = if filled { "Jouer  ›" } else { "Créer  ›" };
    let delete = if s.confirm_delete { "Confirmer ?" } else { "Supprimer" };
    let between = 1.8 * vh;
    let buttons = button_width(p, play, vh) + if filled { button_width(p, delete, vh) + 1.0 * vh } else { 0.0 };
    let fw = 1.8 * vh + info_w + between + buttons + 1.0 * vh;
    let fh = 6.2 * vh;
    let fiche = Rect::new((w - fw) * 0.5, h - 7.5 * vh - fh, fw, fh);
    bordered(p, fiche, 1.2 * vh, 0.1 * vh, LINE, Rgba::hex(0x080A10).with_alpha(120));
    let mid = fiche.y + fh * 0.5;
    p.text(&name, fiche.x + 1.8 * vh, mid - 0.1 * vh, name_tok, WHITE, false);
    p.text(&sub, fiche.x + 1.8 * vh, mid + 1.9 * vh, sub_tok, SOFT, false);
    let mut bx = fiche.x + 1.8 * vh + info_w + between;
    if filled {
        let (edge, fill, color) = if s.confirm_delete {
            (DANGER, DANGER, WHITE)
        } else {
            (DANGER.with_alpha(77), DANGER.with_alpha(20), DANGER_TEXT)
        };
        bx += button(p, delete, bx, mid, vh, edge, fill, color) + 1.0 * vh;
    }
    button(p, play, bx, mid, vh, WHITE.with_alpha(51), ACCENT, WHITE);

    if let Some(e) = &s.error {
        centered(p, e, w * 0.5, h - 17.0 * vh, token(1.3 * vh, true), ERROR_TEXT);
    }
    let mut keys = vec![("← →", "Choisir"), ("Entrée", if filled { "Jouer" } else { "Créer" })];
    if filled {
        keys.push(("Suppr", "Supprimer"));
    }
    hints(p, &keys, w - 5.0 * vh, h - 5.6 * vh, vh, true);
}

pub(super) fn create(p: &mut Painter, s: &State, w: f32, h: f32, vh: f32) {
    p.rect(Rect::new(0.0, 0.0, w, h), BLACK.with_alpha(70), 0.0);
    shade(p, h - 25.0 * vh, w, 25.0 * vh, 0, 150);
    let blink = (started().elapsed().as_secs_f32() * 2.0) as u32 % 2 == 0;
    let form = &s.form;

    let x = 3.0 * vh;
    p.text("KYZAR RP", x, 5.6 * vh, token(2.3 * vh, true), WHITE, false);
    spaced(p, "CRÉATION DE PERSONNAGE", x, 7.6 * vh, token(1.0 * vh, true), ACCENT, 0.2 * vh);

    let dw = 36.0 * vh;
    let field_h = 7.4 * vh;
    let dh = 10.0 * vh + field_h * 4.0;
    let dock = Rect::new(x, 10.0 * vh, dw, dh);
    p.rect(Rect::new(dock.x, dock.y + 0.8 * vh, dw, dh), BLACK.with_alpha(70), 1.2 * vh);
    bordered(p, dock, 1.2 * vh, 0.1 * vh, LINE, PANEL);
    let ix = dock.x + 1.8 * vh;
    let iw = dw - 3.6 * vh;
    p.text("Identité", ix, dock.y + 3.4 * vh, token(1.65 * vh, true), WHITE, false);
    let step = format!("EMPLACEMENT {}", s.chosen + 1);
    let step_tok = token(1.0 * vh, true);
    let step_w = step.chars().count() as f32 * 0.1 * vh + p.measure(&step, step_tok, false);
    spaced(p, &step, ix + iw - step_w, dock.y + 3.4 * vh, step_tok, MUTED, 0.1 * vh);
    p.rect(Rect::new(ix, dock.y + 4.9 * vh, iw, 0.1 * vh), LINE, 0.0);
    spaced(p, "INFORMATIONS", ix, dock.y + 7.6 * vh, token(1.0 * vh, true), MUTED, 0.13 * vh);

    let label_tok = token(1.0 * vh, true);
    let text_tok = token(1.35 * vh, false);
    let box_h = 3.9 * vh;
    let radius = 0.8 * vh;
    let labels = ["PRÉNOM", "NOM", "DATE DE NAISSANCE", "SEXE"];
    for (i, label) in labels.iter().enumerate() {
        let top = dock.y + 9.4 * vh + i as f32 * field_h;
        let focused = form.field == i;
        spaced(p, label, ix, top + 1.0 * vh, label_tok, if focused { ACCENT } else { MUTED }, 0.08 * vh);
        let by = top + 2.0 * vh;
        let mid = by + box_h * 0.5;
        let edge = |on: bool| if on { (0.14 * vh, ACCENT.with_alpha(220)) } else { (0.1 * vh, LINE) };
        match i {
            0 | 1 => {
                let (value, hint) = if i == 0 { (&form.first, "John") } else { (&form.last, "Doe") };
                let (ew, ec) = edge(focused);
                bordered(p, Rect::new(ix, by, iw, box_h), radius, ew, ec, FIELD);
                let tx = ix + 1.2 * vh;
                let typed_w = if value.is_empty() {
                    p.text(hint, tx, mid_base(text_tok, mid), text_tok, FAINT, false);
                    0.0
                } else {
                    p.text(value, tx, mid_base(text_tok, mid), text_tok, WHITE, false)
                };
                if focused && blink {
                    p.rect(Rect::new(tx + typed_w + 0.1 * vh, mid - 0.8 * vh, 0.12 * vh, 1.6 * vh), ACCENT, 0.0);
                }
            }
            2 => {
                let b = &form.birth;
                let part = |from: usize, to: usize| b.get(from..to.min(b.len())).unwrap_or("").to_string();
                let parts = [(part(0, 2), "JJ", 7.0 * vh, 0), (part(2, 4), "MM", 7.0 * vh, 2), (part(4, 8), "AAAA", 10.0 * vh, 4)];
                let filling = match b.len() {
                    0..2 => 0,
                    2..4 => 2,
                    _ => 4,
                };
                let mut bx = ix;
                for (n, (value, hint, pw, start)) in parts.iter().enumerate() {
                    let on = focused && filling == *start;
                    let (ew, ec) = edge(on);
                    bordered(p, Rect::new(bx, by, *pw, box_h), radius, ew, ec, FIELD);
                    let cx = bx + pw * 0.5;
                    if value.is_empty() {
                        centered(p, hint, cx, mid_base(text_tok, mid), text_tok, FAINT);
                    } else {
                        centered(p, value, cx, mid_base(text_tok, mid), text_tok, WHITE);
                    }
                    if on && blink {
                        let vw = p.measure(value, text_tok, false);
                        let caret_x = if value.is_empty() { cx } else { cx + vw * 0.5 + 0.1 * vh };
                        p.rect(Rect::new(caret_x, mid - 0.8 * vh, 0.12 * vh, 1.6 * vh), ACCENT, 0.0);
                    }
                    bx += pw;
                    if n < 2 {
                        let slash_tok = token(1.35 * vh, false);
                        centered(p, "/", bx + 1.0 * vh, mid_base(slash_tok, mid), slash_tok, FAINT);
                        bx += 2.0 * vh;
                    }
                }
            }
            _ => {
                let half = (iw - 1.0 * vh) * 0.5;
                for (n, label) in ["Homme", "Femme"].iter().enumerate() {
                    let chosen = form.female == (n == 1);
                    let r = Rect::new(ix + n as f32 * (half + 1.0 * vh), by, half, box_h);
                    let (edge_w, edge_c, fill) = if chosen {
                        (0.14 * vh, if focused { ACCENT } else { ACCENT.with_alpha(160) }, ACCENT.with_alpha(70))
                    } else {
                        (0.1 * vh, LINE, FIELD)
                    };
                    bordered(p, r, radius, edge_w, edge_c, fill);
                    let tok = token(1.35 * vh, chosen);
                    centered(p, label, r.x + half * 0.5, mid_base(tok, mid), tok, if chosen { WHITE } else { SOFT });
                }
            }
        }
    }

    let label = "Terminer la création";
    let tok = token(1.45 * vh, true);
    let dot_d = 0.7 * vh;
    let bw = p.measure(label, tok, false) + 5.0 * vh + dot_d;
    let bh = 5.0 * vh;
    let btn = Rect::new(w - 3.0 * vh - bw, h - 3.0 * vh - bh, bw, bh);
    p.rect(Rect::new(btn.x - 0.5 * vh, btn.y - 0.5 * vh, bw + 1.0 * vh, bh + 1.0 * vh), ACCENT.with_alpha(40), 1.6 * vh);
    bordered(p, btn, 1.1 * vh, 0.1 * vh, WHITE.with_alpha(51), ACCENT);
    let mid = btn.y + bh * 0.5;
    p.text(label, btn.x + 2.2 * vh, mid_base(tok, mid), tok, WHITE, false);
    p.rect(Rect::new(btn.right() - 2.2 * vh - dot_d, mid - dot_d * 0.5, dot_d, dot_d), WHITE, dot_d * 0.5);
    if let Some(e) = &s.error {
        let etok = token(1.3 * vh, true);
        let ew = p.measure(e, etok, false);
        p.text(e, btn.x - 2.0 * vh - ew, mid_base(etok, mid), etok, ERROR_TEXT, false);
    }

    hints(
        p,
        &[("↑ ↓", "Champ"), ("← →", "Sexe"), ("Entrée", "Valider"), ("Échap", "Retour")],
        x,
        h - 5.5 * vh,
        vh,
        false,
    );
}
