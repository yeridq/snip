//! Global hotkeys through a low-level keyboard hook on a thread of its own.
//!
//! A hook (rather than RegisterHotKey) is what lets Snip take Win + Shift + S from Windows: the key is
//! swallowed before Explorer sees it. When a Win combination is swallowed, a harmless unassigned key (vk 0xE8) is
//! injected while Win is still down, so releasing Win doesn't open the Start menu.
//!
//! Every key pressed anywhere, also inside games, waits for the hook, and Windows silently drops a hook that once
//! answers too slowly (say a page of it had to come back from disk while the PC was short of memory). After that no
//! shortcut works, and neither does recording a new one. So the hook procedure does as little as it can: it reads and
//! writes only fixed tables in one static, runs on code and stack that are locked in RAM, allocates nothing, and posts
//! what it decided to its own thread, which acts on it once the key has gone on its way. The hook is also put back
//! every minute, and right before a new shortcut is recorded, in case Windows dropped it anyway.

use std::sync::mpsc;

use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::VirtualLock;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, GetCurrentThreadStackLimits, SetThreadPriority,
    THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
}

impl Hotkey {
    pub const fn new(ctrl: bool, alt: bool, shift: bool, win: bool, vk: u32) -> Self {
        Hotkey { ctrl, alt, shift, win, vk }
    }

    /// "Win + Shift + S", "Ctrl + ]".
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.win {
            parts.push("Win".into());
        }
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        parts.push(key_name(self.vk));
        parts.join(" + ")
    }

    /// A shortcut that leaves typing alone: it uses Ctrl, Alt or Win, or a key nobody types with (see `works_alone`).
    /// "S", or Shift + S, would take every S typed anywhere.
    pub fn is_safe(&self) -> bool {
        self.ctrl || self.alt || self.win || works_alone(self.vk)
    }

    fn pack(&self) -> isize {
        (self.vk & 0xFFFF) as isize
            | (self.ctrl as isize) << 16
            | (self.alt as isize) << 17
            | (self.shift as isize) << 18
            | (self.win as isize) << 19
    }

    fn unpack(v: isize) -> Hotkey {
        Hotkey {
            vk: (v & 0xFFFF) as u32,
            ctrl: v >> 16 & 1 != 0,
            alt: v >> 17 & 1 != 0,
            shift: v >> 18 & 1 != 0,
            win: v >> 19 & 1 != 0,
        }
    }
}

/// Keys that make a fine shortcut on their own: F1–F24, Pause, Print Screen, Scroll Lock and the browser, volume,
/// media and launch keys.
pub fn works_alone(vk: u32) -> bool {
    matches!(vk, 0x70..=0x87 | 0x13 | 0x2C | 0x91 | 0xA6..=0xB7)
}

pub fn key_name(vk: u32) -> String {
    let fixed = match VIRTUAL_KEY(vk as u16) {
        VK_SNAPSHOT => Some("Print Screen"),
        VK_SPACE => Some("Space"),
        VK_ESCAPE => Some("Esc"),
        VK_RETURN => Some("Enter"),
        VK_TAB => Some("Tab"),
        VK_BACK => Some("Backspace"),
        VK_DELETE => Some("Delete"),
        VK_INSERT => Some("Insert"),
        VK_HOME => Some("Home"),
        VK_END => Some("End"),
        VK_PRIOR => Some("Page Up"),
        VK_NEXT => Some("Page Down"),
        VK_LEFT => Some("Left"),
        VK_RIGHT => Some("Right"),
        VK_UP => Some("Up"),
        VK_DOWN => Some("Down"),
        VK_PAUSE => Some("Pause"),
        _ => None,
    };
    if let Some(f) = fixed {
        return f.to_string();
    }
    if (VK_F1.0 as u32..=VK_F24.0 as u32).contains(&vk) {
        return format!("F{}", vk - VK_F1.0 as u32 + 1);
    }
    unsafe {
        let sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
        let mut buf = [0u16; 64];
        let n = GetKeyNameTextW((sc << 16) as i32, &mut buf);
        if n > 0 {
            let s = String::from_utf16_lossy(&buf[..n as usize]);
            // Letters come back as "S"; keep single characters upper-case.
            return if s.chars().count() == 1 { s.to_uppercase() } else { s };
        }
    }
    format!("Key {vk}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookEvent {
    /// One of the registered hotkeys (its id).
    Hotkey(u32),
    /// Result of `begin_capture`: the combo pressed, or None when Esc cancelled.
    Captured(Option<Hotkey>),
    /// While capturing: a combo that would get in the way of typing (see `Hotkey::is_safe`). Capturing goes on.
    Rejected(Hotkey),
}

impl HookEvent {
    /// As the two words of a thread message.
    fn encode(self) -> (usize, isize) {
        match self {
            HookEvent::Hotkey(id) => (1, id as isize),
            HookEvent::Captured(Some(h)) => (2, h.pack()),
            HookEvent::Captured(None) => (3, 0),
            HookEvent::Rejected(h) => (4, h.pack()),
        }
    }

    fn decode(w: usize, l: isize) -> Option<HookEvent> {
        Some(match w {
            1 => HookEvent::Hotkey(l as u32),
            2 => HookEvent::Captured(Some(Hotkey::unpack(l))),
            3 => HookEvent::Captured(None),
            4 => HookEvent::Rejected(Hotkey::unpack(l)),
            _ => return None,
        })
    }
}

type Sink = Box<dyn Fn(HookEvent) + Send>;

const MAX_HOTKEYS: usize = 8;
const MAX_EATEN: usize = 16;
const NO_HOTKEY: (u32, Hotkey) = (0, Hotkey::new(false, false, false, false, 0));

/// Everything the hook procedure reads or writes: fixed size, nothing on the heap, in one static locked in RAM.
struct State {
    hotkeys: [(u32, Hotkey); MAX_HOTKEYS],
    n_hotkeys: usize,
    capturing: bool,
    /// While non-zero (the overlay is open), Esc is swallowed and posted to this window.
    escape_target: isize,
    /// Keys whose key-down was swallowed: their repeats and key-up are swallowed too.
    eaten: [u32; MAX_EATEN],
    n_eaten: usize,
    /// The hook thread (0 = not running) and this process.
    thread: u32,
    pid: u32,
}

impl State {
    const fn new() -> State {
        State {
            hotkeys: [NO_HOTKEY; MAX_HOTKEYS],
            n_hotkeys: 0,
            capturing: false,
            escape_target: 0,
            eaten: [0; MAX_EATEN],
            n_eaten: 0,
            thread: 0,
            pid: 0,
        }
    }

    #[inline(always)]
    fn hotkey_for(&self, combo: &Hotkey) -> Option<u32> {
        self.hotkeys[..self.n_hotkeys].iter().find(|(_, h)| h == combo).map(|(id, _)| *id)
    }

    #[inline(always)]
    fn eaten_at(&self, vk: u32) -> Option<usize> {
        self.eaten[..self.n_eaten].iter().position(|&k| k == vk)
    }

    #[inline(always)]
    fn eat(&mut self, vk: u32) {
        if self.n_eaten < MAX_EATEN && self.eaten_at(vk).is_none() {
            self.eaten[self.n_eaten] = vk;
            self.n_eaten += 1;
        }
    }

    #[inline(always)]
    fn uneat(&mut self, i: usize) {
        self.n_eaten -= 1;
        self.eaten[i] = self.eaten[self.n_eaten];
    }
}

static STATE: Mutex<State> = Mutex::new(State::new());
/// Called on the hook thread, after the hook procedure has answered.
static SINK: Mutex<Option<Sink>> = Mutex::new(None);

const MARK: usize = 0x5E1F_5E1F; // dwExtraInfo of the keys Snip injects itself
const WM_MASK: u32 = WM_APP + 1;
const WM_STOP: u32 = WM_APP + 2;
const WM_EVENT: u32 = WM_APP + 3;
const WM_REFRESH: u32 = WM_APP + 4;
const TIMER_REFRESH: usize = 7;
/// How often the hook is put back, in case Windows dropped it.
const REFRESH_MS: u32 = 60 * 1000;
/// Sent to the escape target while it is set (the overlay): Esc works even if the overlay has no focus.
pub const WM_HOOK_ESCAPE: u32 = WM_APP + 40;

#[inline(always)]
fn down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000 != 0 }
}

#[inline(always)]
fn is_modifier(vk: u32) -> bool {
    matches!(
        VIRTUAL_KEY(vk as u16),
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN
    )
}

/// `vk` with the modifiers held right now.
#[inline(always)]
fn current(vk: u32) -> Hotkey {
    Hotkey {
        ctrl: down(VK_CONTROL),
        alt: down(VK_MENU),
        shift: down(VK_SHIFT),
        win: down(VK_LWIN) || down(VK_RWIN),
        vk,
    }
}

/// Whether a window of this process (`pid`) is in front.
#[inline(always)]
fn ours_in_front(pid: u32) -> bool {
    unsafe {
        let mut p = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut p as *mut u32));
        p != 0 && p == pid
    }
}

/// What the hook does with one key event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Verdict {
    swallow: bool,
    event: Option<HookEvent>,
    /// A Win combination was swallowed: tap a harmless key, so letting go of Win doesn't open Start.
    mask: bool,
    /// Post WM_HOOK_ESCAPE to this window (0 = none).
    escape_to: isize,
}

impl Verdict {
    #[inline(always)]
    fn swallow(event: Option<HookEvent>, mask: bool) -> Verdict {
        Verdict { swallow: true, event, mask, escape_to: 0 }
    }
}

/// Decides about one key event. `combo` gives a key with the modifiers held now, `in_front` whether a window of
/// the process with that id is in front.
#[inline(always)]
fn on_key(st: &mut State, vk: u32, is_down: bool, combo: impl Fn(u32) -> Hotkey, in_front: impl Fn(u32) -> bool) -> Verdict {
    if !is_down {
        if let Some(i) = st.eaten_at(vk) {
            st.uneat(i);
            return Verdict::swallow(None, false);
        }
        // Print Screen may arrive as a key-up only.
        if vk == VK_SNAPSHOT.0 as u32 {
            let c = combo(vk);
            if st.capturing && in_front(st.pid) {
                st.capturing = false;
                return Verdict::swallow(Some(HookEvent::Captured(Some(c))), false);
            }
            if let Some(id) = st.hotkey_for(&c) {
                return Verdict::swallow(Some(HookEvent::Hotkey(id)), false);
            }
        }
        return Verdict::default();
    }
    if st.eaten_at(vk).is_some() {
        return Verdict::swallow(None, false); // auto-repeat of a key we took
    }
    if is_modifier(vk) {
        return Verdict::default();
    }
    let c = combo(vk);
    // A new shortcut is being recorded: it is the next combo pressed while Snip's window is in front. Keys typed into
    // another app meanwhile are left alone (and the shortcuts keep working there).
    if st.capturing && in_front(st.pid) {
        st.eat(vk);
        let plain_esc = vk == VK_ESCAPE.0 as u32 && !c.ctrl && !c.alt && !c.shift && !c.win;
        let event = if plain_esc {
            st.capturing = false;
            HookEvent::Captured(None)
        } else if c.is_safe() {
            st.capturing = false;
            HookEvent::Captured(Some(c))
        } else {
            HookEvent::Rejected(c)
        };
        return Verdict::swallow(Some(event), c.win);
    }
    if vk == VK_ESCAPE.0 as u32 && st.escape_target != 0 {
        st.eat(vk);
        return Verdict { swallow: true, event: None, mask: false, escape_to: st.escape_target };
    }
    if let Some(id) = st.hotkey_for(&c) {
        st.eat(vk);
        return Verdict::swallow(Some(HookEvent::Hotkey(id)), c.win);
    }
    Verdict::default()
}

/// Carries out a verdict without waiting for anything: messages only.
#[inline(always)]
fn act(thread: u32, v: &Verdict) {
    unsafe {
        if v.escape_to != 0 {
            let _ = PostMessageW(Some(HWND(v.escape_to as *mut _)), WM_HOOK_ESCAPE, WPARAM(0), LPARAM(0));
        }
        if v.mask {
            let _ = PostThreadMessageW(thread, WM_MASK, WPARAM(0), LPARAM(0));
        }
        if let Some(e) = v.event {
            let (w, l) = e.encode();
            let _ = PostThreadMessageW(thread, WM_EVENT, WPARAM(w), LPARAM(l));
        }
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if k.dwExtraInfo != MARK && (is_down || is_up) {
            if let Some(mut st) = STATE.try_lock() {
                let v = on_key(&mut st, k.vkCode, is_down, current, ours_in_front);
                let thread = st.thread;
                drop(st);
                act(thread, &v);
                if v.swallow {
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn send_mask() {
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0xE8),
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: MARK,
            },
        },
    };
    unsafe {
        SendInput(&[key(false), key(true)], std::mem::size_of::<INPUT>() as i32);
    }
}

/// Locks the pages under [addr, addr + len) in RAM.
fn lock(addr: usize, len: usize) -> windows::core::Result<()> {
    let lo = addr & !0xFFF;
    let hi = (addr + len + 0xFFF) & !0xFFF;
    unsafe { VirtualLock(lo as *const _, hi - lo) }
}

/// The hook procedure runs on this thread's stack, a little below where the thread waits for messages: commit that
/// stretch (a big local touches every page of it) and lock it, up to the top of the stack.
#[inline(never)]
fn lock_stack() -> windows::core::Result<()> {
    // 16 KB is ample for `hook_proc` and fits cleanly within Windows' default working-set lock quota.
    let mut probe = [0u8; 16 * 1024];
    std::hint::black_box(&mut probe);
    let start = probe.as_ptr() as usize;
    let (mut low, mut high) = (0usize, 0usize);
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    let len = if high > start { (high - start).min(24 * 1024) } else { probe.len() };
    lock(start, len)
}

/// Keeps the hook's code, its tables and the stack it runs on in RAM (they stay when the app gives memory back while
/// idle), so a key never waits for the disk.
fn pin_hot_pages() {
    let code = (hook_proc as *const () as usize) & !0xFFF;
    let results = [
        ("code", lock(code.saturating_sub(0x1000), 0x4000)),
        ("tables", lock(&STATE as *const _ as usize, std::mem::size_of_val(&STATE))),
        ("stack", lock_stack()),
    ];
    for (what, r) in results {
        if let Err(e) = r {
            log::warn!("keyboard hook: could not lock its {what} in memory: {e}");
        }
    }
}

fn install() -> Option<HHOOK> {
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(module.into()), 0).ok()
    }
}

/// Starts the hook thread. `sink` is called on the hook thread and must return at once.
pub fn start(sink: impl Fn(HookEvent) + Send + 'static) -> Result<(), String> {
    *SINK.lock() = Some(Box::new(sink));
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("snip-hook".into())
        .spawn(move || unsafe {
            // A game can keep every core busy; the hook must still answer at once or every key lags.
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            pin_hot_pages();
            {
                let mut st = STATE.lock();
                st.thread = GetCurrentThreadId();
                st.pid = GetCurrentProcessId();
                st.n_eaten = 0;
            }
            let mut hook = install();
            let _ = tx.send(hook.is_some());
            if hook.is_none() {
                STATE.lock().thread = 0;
                return;
            }
            SetTimer(None, TIMER_REFRESH, REFRESH_MS, None);
            let mut msg = MSG::default();
            loop {
                let r = GetMessageW(&mut msg, None, 0, 0).0;
                if r == 0 || r == -1 {
                    break;
                }
                match msg.message {
                    WM_EVENT => {
                        if let Some(e) = HookEvent::decode(msg.wParam.0, msg.lParam.0) {
                            if let Some(sink) = SINK.lock().as_ref() {
                                sink(e);
                            }
                        }
                    }
                    WM_MASK => send_mask(),
                    // Put the hook back (Windows may have dropped it without a word).
                    WM_TIMER | WM_REFRESH => {
                        if let Some(fresh) = install() {
                            if let Some(old) = hook.replace(fresh) {
                                let _ = UnhookWindowsHookEx(old);
                            }
                        }
                    }
                    WM_STOP => break,
                    _ => {}
                }
            }
            if let Some(h) = hook {
                let _ = UnhookWindowsHookEx(h);
            }
            STATE.lock().thread = 0;
        })
        .map_err(|e| e.to_string())?;
    match rx.recv() {
        Ok(true) => Ok(()),
        _ => Err("could not install the keyboard hook".into()),
    }
}

fn post_to_hook(msg: u32) {
    let thread = STATE.lock().thread;
    if thread != 0 {
        unsafe {
            let _ = PostThreadMessageW(thread, msg, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn stop() {
    post_to_hook(WM_STOP);
}

/// Replaces the hotkey table: (id, combo). Up to 8.
pub fn set_hotkeys(list: Vec<(u32, Hotkey)>) {
    let mut table = [NO_HOTKEY; MAX_HOTKEYS];
    let n = list.len().min(MAX_HOTKEYS);
    table[..n].copy_from_slice(&list[..n]);
    let mut st = STATE.lock();
    st.hotkeys = table;
    st.n_hotkeys = n;
}

/// The next key combination pressed while Snip's window is in front is reported (and swallowed) instead of acting.
pub fn begin_capture() {
    STATE.lock().capturing = true;
    // The user is about to press it: make sure the hook is there to see it.
    post_to_hook(WM_REFRESH);
}

pub fn cancel_capture() {
    STATE.lock().capturing = false;
}

/// While set, Esc is swallowed and posted to this window as WM_HOOK_ESCAPE.
pub fn set_escape_target(hwnd: Option<isize>) {
    STATE.lock().escape_target = hwnd.unwrap_or(0);
}

pub fn is_running() -> bool {
    STATE.lock().thread != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut st = State::new();
        st.hotkeys[0] = (1, Hotkey::new(false, false, true, true, 'S' as u32));
        st.hotkeys[1] = (2, Hotkey::new(true, false, false, false, 0xDD));
        st.n_hotkeys = 2;
        st.pid = 7;
        st
    }
    fn plain(vk: u32) -> Hotkey {
        Hotkey { vk, ..Default::default() }
    }
    fn ctrl(vk: u32) -> Hotkey {
        Hotkey { ctrl: true, vk, ..Default::default() }
    }
    fn shift(vk: u32) -> Hotkey {
        Hotkey { shift: true, vk, ..Default::default() }
    }
    fn front(pid: u32) -> bool {
        pid == 7
    }
    fn away(_: u32) -> bool {
        false
    }

    #[test]
    fn unrelated_keys_pass_and_eaten_keys_stay_eaten_until_released() {
        let mut st = state();
        assert_eq!(on_key(&mut st, 'S' as u32, true, plain, front), Verdict::default());
        assert_eq!(on_key(&mut st, 'S' as u32, false, plain, front), Verdict::default());
        st.eat('X' as u32);
        assert!(on_key(&mut st, 'X' as u32, true, plain, front).swallow);
        assert!(on_key(&mut st, 'X' as u32, false, plain, front).swallow);
        assert!(!on_key(&mut st, 'X' as u32, false, plain, front).swallow);
        assert_eq!(st.n_eaten, 0);
    }

    #[test]
    fn a_hotkey_fires_once_and_its_repeats_and_key_up_are_swallowed() {
        let mut st = state();
        let v = on_key(&mut st, 0xDD, true, ctrl, away);
        assert_eq!(v, Verdict::swallow(Some(HookEvent::Hotkey(2)), false));
        assert_eq!(on_key(&mut st, 0xDD, true, ctrl, away), Verdict::swallow(None, false));
        assert_eq!(on_key(&mut st, 0xDD, false, plain, away), Verdict::swallow(None, false));
        assert_eq!(st.n_eaten, 0);
        // a Win combination also masks the Win key
        assert!(on_key(&mut st, 'S' as u32, true, |vk| Hotkey { win: true, shift: true, vk, ..Default::default() }, away).mask);
    }

    #[test]
    fn capture_takes_the_next_combo_pressed_in_snips_window_and_esc_cancels() {
        let mut st = state();
        st.capturing = true;
        // typed into another app: left alone, and the shortcuts keep working there
        assert_eq!(on_key(&mut st, 'K' as u32, true, ctrl, away), Verdict::default());
        assert_eq!(on_key(&mut st, 0xDD, true, ctrl, away).event, Some(HookEvent::Hotkey(2)));
        on_key(&mut st, 0xDD, false, plain, away);
        assert!(st.capturing);
        // in Snip's window, even an existing shortcut is taken as the new one
        let v = on_key(&mut st, 0xDD, true, ctrl, front);
        assert_eq!(v, Verdict::swallow(Some(HookEvent::Captured(Some(ctrl(0xDD)))), false));
        assert!(!st.capturing);
        assert!(on_key(&mut st, 0xDD, false, plain, front).swallow);
        st.capturing = true;
        let v = on_key(&mut st, VK_ESCAPE.0 as u32, true, plain, front);
        assert_eq!(v.event, Some(HookEvent::Captured(None)));
        assert!(v.swallow && !st.capturing);
    }

    #[test]
    fn capture_refuses_keys_that_would_take_typing_and_goes_on() {
        let mut st = state();
        st.capturing = true;
        let v = on_key(&mut st, 'S' as u32, true, shift, front);
        assert_eq!(v, Verdict::swallow(Some(HookEvent::Rejected(shift('S' as u32))), false));
        assert!(st.capturing);
        assert!(on_key(&mut st, 'S' as u32, false, plain, front).swallow);
        let v = on_key(&mut st, VK_F9.0 as u32, true, plain, front);
        assert_eq!(v.event, Some(HookEvent::Captured(Some(plain(VK_F9.0 as u32)))));
        assert!(!st.capturing);
    }

    #[test]
    fn print_screen_can_be_recorded_from_its_key_up_alone() {
        let mut st = state();
        st.capturing = true;
        let v = on_key(&mut st, VK_SNAPSHOT.0 as u32, false, plain, front);
        assert_eq!(v.event, Some(HookEvent::Captured(Some(plain(VK_SNAPSHOT.0 as u32)))));
    }

    #[test]
    fn events_survive_the_trip_through_a_thread_message() {
        for e in [
            HookEvent::Hotkey(4),
            HookEvent::Captured(None),
            HookEvent::Captured(Some(Hotkey::new(true, true, true, true, 0xDB))),
            HookEvent::Captured(Some(Hotkey::new(false, false, false, false, 0x7C))),
            HookEvent::Rejected(Hotkey::new(false, false, true, false, 'S' as u32)),
        ] {
            let (w, l) = e.encode();
            assert_eq!(HookEvent::decode(w, l), Some(e));
        }
        assert_eq!(HookEvent::decode(9, 0), None);
    }

    #[test]
    fn safe_shortcuts_leave_typing_alone() {
        assert!(ctrl(0xDB).is_safe());
        assert!(Hotkey::new(false, true, false, false, 'S' as u32).is_safe());
        assert!(Hotkey::new(false, false, true, true, 'S' as u32).is_safe());
        assert!(plain(VK_F10.0 as u32).is_safe());
        assert!(plain(VK_SNAPSHOT.0 as u32).is_safe());
        assert!(plain(VK_MEDIA_PLAY_PAUSE.0 as u32).is_safe());
        assert!(!plain('S' as u32).is_safe());
        assert!(!shift('S' as u32).is_safe());
        assert!(!plain(VK_INSERT.0 as u32).is_safe());
        assert!(!plain(VK_SPACE.0 as u32).is_safe());
        assert!(!plain(VK_NUMPAD0.0 as u32).is_safe());
    }

    #[test]
    fn the_table_holds_up_to_eight_and_eaten_keys_never_overflow() {
        let mut st = state();
        for k in 0..40u32 {
            st.eat(0x41 + k);
        }
        assert_eq!(st.n_eaten, MAX_EATEN);
        set_hotkeys((0..12).map(|i| (i, plain(0x70 + i))).collect());
        assert_eq!(STATE.lock().n_hotkeys, MAX_HOTKEYS);
        set_hotkeys(Vec::new());
    }

    #[test]
    fn labels() {
        assert_eq!(Hotkey::new(false, false, true, true, VK_SNAPSHOT.0 as u32).label(), "Win + Shift + Print Screen");
        assert_eq!(Hotkey::new(true, false, false, false, VK_F5.0 as u32).label(), "Ctrl + F5");
    }
}
