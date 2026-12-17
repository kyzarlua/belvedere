use std::collections::{HashMap, VecDeque};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Media::Audio::{
    CALLBACK_NULL, HWAVEIN, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE, waveInAddBuffer,
    waveInOpen, waveInPrepareHeader, waveInStart, waveOutOpen, waveOutPrepareHeader, waveOutWrite,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::{Screen, VOICE_M, lock, system_line, takes_input};

const RATE: u32 = 16_000;
const FRAME: usize = 320;
const BUFFERS: usize = 6;
const PRIME: usize = FRAME * 2;
const QUEUE_MAX: usize = FRAME * 8;
const SPEAKING: Duration = Duration::from_millis(300);
const FORGET: Duration = Duration::from_secs(5);

const INDEX: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const STEP: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118,
    130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060,
    1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484,
    7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

struct Speaker {
    queue: VecDeque<i16>,
    gain: f32,
    primed: bool,
    last: Instant,
}

static MIX: Mutex<Option<HashMap<u32, Speaker>>> = Mutex::new(None);
static TALKING: AtomicBool = AtomicBool::new(false);

fn mix() -> MutexGuard<'static, Option<HashMap<u32, Speaker>>> {
    MIX.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn talking() -> bool {
    TALKING.load(Ordering::Relaxed)
}

pub fn speaking(id: u32) -> bool {
    mix().as_ref().and_then(|m| m.get(&id)).is_some_and(|s| s.last.elapsed() < SPEAKING)
}

fn format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

fn decode_step(code: u8, pred: &mut i32, index: &mut i32) -> i16 {
    let step = STEP[*index as usize];
    let mut diff = step >> 3;
    if code & 4 != 0 {
        diff += step;
    }
    if code & 2 != 0 {
        diff += step >> 1;
    }
    if code & 1 != 0 {
        diff += step >> 2;
    }
    *pred = if code & 8 != 0 { *pred - diff } else { *pred + diff }.clamp(-32768, 32767);
    *index = (*index + INDEX[code as usize]).clamp(0, 88);
    *pred as i16
}

fn encode(samples: &[i16], state: &mut (i32, i32)) -> Vec<u8> {
    let (pred, index) = state;
    let mut out = vec![0xFF, b'V'];
    out.extend_from_slice(&(*pred as i16).to_le_bytes());
    out.push(*index as u8);
    for pair in samples.chunks(2) {
        let mut byte = 0u8;
        for (k, &s) in pair.iter().enumerate() {
            let step = STEP[*index as usize];
            let mut diff = i32::from(s) - *pred;
            let mut code = 0u8;
            if diff < 0 {
                code = 8;
                diff = -diff;
            }
            if diff >= step {
                code |= 4;
                diff -= step;
            }
            if diff >= step >> 1 {
                code |= 2;
                diff -= step >> 1;
            }
            if diff >= step >> 2 {
                code |= 1;
            }
            decode_step(code, pred, index);
            byte |= code << (k * 4);
        }
        out.push(byte);
    }
    out
}

fn decode(frame: &[u8]) -> Option<Vec<i16>> {
    let [p0, p1, index, data @ ..] = frame else { return None };
    let mut pred = i32::from(i16::from_le_bytes([*p0, *p1]));
    let mut index = i32::from(*index).min(88);
    let mut out = Vec::with_capacity(data.len() * 2);
    for byte in data {
        out.push(decode_step(byte & 0x0F, &mut pred, &mut index));
        out.push(decode_step(byte >> 4, &mut pred, &mut index));
    }
    Some(out)
}

pub fn receive(packet: &[u8]) {
    let [a, b, c, d, frame @ ..] = packet else { return };
    let id = u32::from_le_bytes([*a, *b, *c, *d]);
    let Some(samples) = decode(frame) else { return };
    let gain = {
        let s = lock();
        let (Some(view), Some(remote)) = (s.view, s.remotes.iter().find(|r| r.id == id)) else { return };
        let d = super::dot(super::sub(remote.pos, view.pos), super::sub(remote.pos, view.pos)).sqrt();
        ((VOICE_M - d) / VOICE_M).clamp(0.0, 1.0).powf(1.5)
    };
    let mut guard = mix();
    let speaker = guard.get_or_insert_with(HashMap::new).entry(id).or_insert_with(|| Speaker {
        queue: VecDeque::new(),
        gain,
        primed: false,
        last: Instant::now(),
    });
    speaker.gain = gain;
    speaker.last = Instant::now();
    speaker.queue.extend(samples);
    let excess = speaker.queue.len().saturating_sub(QUEUE_MAX);
    speaker.queue.drain(..excess);
}

fn fill(out: &mut [i16]) {
    let mut acc = [0f32; FRAME];
    if let Some(speakers) = mix().as_mut() {
        speakers.retain(|_, s| s.last.elapsed() < FORGET);
        for s in speakers.values_mut() {
            if !s.primed && s.queue.len() >= PRIME {
                s.primed = true;
            }
            if !s.primed {
                continue;
            }
            for (slot, sample) in acc.iter_mut().zip(s.queue.drain(..FRAME.min(s.queue.len()))) {
                *slot += f32::from(sample) * s.gain;
            }
            s.primed = !s.queue.is_empty();
        }
    }
    for (o, a) in out.iter_mut().zip(acc) {
        *o = a.clamp(-32768.0, 32767.0) as i16;
    }
}

fn headers(buffers: &mut [Vec<i16>]) -> Box<[WAVEHDR]> {
    buffers
        .iter_mut()
        .map(|b| WAVEHDR { lpData: b.as_mut_ptr().cast(), dwBufferLength: (FRAME * 2) as u32, ..Default::default() })
        .collect()
}

fn play() {
    let mut out: HWAVEOUT = std::ptr::null_mut();
    if unsafe { waveOutOpen(&mut out, WAVE_MAPPER, &format(), 0, 0, CALLBACK_NULL) } != 0 {
        return;
    }
    let mut buffers = vec![vec![0i16; FRAME]; BUFFERS];
    let mut hdrs = headers(&mut buffers);
    let size = size_of::<WAVEHDR>() as u32;
    for h in hdrs.iter_mut() {
        unsafe {
            waveOutPrepareHeader(out, h, size);
            waveOutWrite(out, h, size);
        }
    }
    let mut next = 0;
    loop {
        if unsafe { std::ptr::read_volatile(std::ptr::addr_of!(hdrs[next].dwFlags)) } & WHDR_DONE == 0 {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        fill(&mut buffers[next]);
        unsafe { waveOutWrite(out, &mut hdrs[next], size) };
        next = (next + 1) % BUFFERS;
    }
}

fn push_to_talk(key: i32) -> bool {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        pid == GetCurrentProcessId() && GetAsyncKeyState(key) < 0
    }
}

fn capture(socket: UdpSocket, key: i32) {
    let mut input: HWAVEIN = std::ptr::null_mut();
    if unsafe { waveInOpen(&mut input, WAVE_MAPPER, &format(), 0, 0, CALLBACK_NULL) } != 0 {
        system_line(&mut lock(), "Aucun micro détecté : chat vocal en écoute seule".to_string());
        return;
    }
    let mut buffers = vec![vec![0i16; FRAME]; BUFFERS];
    let mut hdrs = headers(&mut buffers);
    let size = size_of::<WAVEHDR>() as u32;
    for h in hdrs.iter_mut() {
        unsafe {
            waveInPrepareHeader(input, h, size);
            waveInAddBuffer(input, h, size);
        }
    }
    unsafe { waveInStart(input) };
    let mut state = (0i32, 0i32);
    let mut next = 0;
    loop {
        if unsafe { std::ptr::read_volatile(std::ptr::addr_of!(hdrs[next].dwFlags)) } & WHDR_DONE == 0 {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        let on = push_to_talk(key) && !takes_input() && lock().screen == Screen::Playing;
        TALKING.store(on, Ordering::Relaxed);
        if on {
            let _ = socket.send(&encode(&buffers[next], &mut state));
        }
        unsafe { waveInAddBuffer(input, &mut hdrs[next], size) };
        next = (next + 1) % BUFFERS;
    }
}

pub fn start(socket: &UdpSocket, key: char) {
    let Ok(sender) = socket.try_clone() else { return };
    let key = key.to_ascii_uppercase() as i32;
    let _ = std::thread::Builder::new().name("larp-rp-voice-out".into()).spawn(play);
    let _ = std::thread::Builder::new().name("larp-rp-voice-in".into()).spawn(move || capture(sender, key));
}
