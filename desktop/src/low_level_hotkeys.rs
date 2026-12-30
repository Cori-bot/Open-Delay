use std::sync::Arc;

use open_delay_service::Service;
use tauri_plugin_global_shortcut::Shortcut;

use crate::NativeCommand;

pub struct Binding {
    shortcut: Shortcut,
    label: &'static str,
    name: &'static str,
}

impl Binding {
    pub fn parse(value: &str, name: &'static str, label: &'static str) -> Result<Self, String> {
        value
            .parse::<Shortcut>()
            .map(|shortcut| Self {
                shortcut,
                label,
                name,
            })
            .map_err(|error| error.to_string())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        collections::HashSet,
        ptr,
        sync::{
            atomic::{AtomicPtr, AtomicU64, Ordering},
            mpsc,
        },
        thread::{self, JoinHandle},
    };
    use tauri_plugin_global_shortcut::Modifiers;
    use windows_sys::Win32::{
        Foundation::{GetLastError, LPARAM, LRESULT, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
                VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
            },
            WindowsAndMessaging::{
                CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
                UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG, PM_NOREMOVE,
                WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
            },
        },
    };

    const MOD_SHIFT: u8 = 1;
    const MOD_CONTROL: u8 = 2;
    const MOD_ALT: u8 = 4;
    const MOD_SUPER: u8 = 8;

    struct HookBinding {
        vk: u32,
        extended: Option<bool>,
        modifiers: u8,
        label: &'static str,
        name: &'static str,
    }

    struct HookContext {
        bindings: Vec<HookBinding>,
        pressed_bindings: HashSet<(u32, bool)>,
        service: Service,
        commands: tokio::sync::mpsc::Sender<NativeCommand>,
        drops: Arc<AtomicU64>,
    }

    static CONTEXT: AtomicPtr<HookContext> = AtomicPtr::new(ptr::null_mut());

    pub struct HookWorker {
        thread_id: u32,
        thread: Option<JoinHandle<Result<(), String>>>,
    }

    impl HookWorker {
        pub fn start(
            bindings: Vec<Binding>,
            service: Service,
            commands: tokio::sync::mpsc::Sender<NativeCommand>,
            drops: Arc<AtomicU64>,
        ) -> Result<Self, String> {
            let mut seen = HashSet::new();
            let bindings = bindings
                .into_iter()
                .map(|binding| {
                    let (vk, extended) = vk_code(binding.shortcut.key)?;
                    let mut modifiers = 0;
                    if binding.shortcut.mods.contains(Modifiers::SHIFT) {
                        modifiers |= MOD_SHIFT;
                    }
                    if binding.shortcut.mods.contains(Modifiers::CONTROL) {
                        modifiers |= MOD_CONTROL;
                    }
                    if binding.shortcut.mods.contains(Modifiers::ALT) {
                        modifiers |= MOD_ALT;
                    }
                    if binding.shortcut.mods.contains(Modifiers::SUPER) {
                        modifiers |= MOD_SUPER;
                    }
                    if !seen.insert((vk, modifiers, extended)) {
                        return Err(format!(
                            "Two configured shortcuts map to the same Windows key: {}",
                            binding.shortcut
                        ));
                    }
                    Ok(HookBinding {
                        vk,
                        extended,
                        modifiers,
                        label: binding.label,
                        name: binding.name,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let context = Box::new(HookContext {
                bindings,
                pressed_bindings: HashSet::new(),
                service,
                commands,
                drops,
            });
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let thread = thread::Builder::new()
                .name("open-delay-keyboard-hook".into())
                .spawn(move || hook_thread(context, ready_tx))
                .map_err(|error| format!("Could not start hook thread: {error}"))?;
            let thread_id = match ready_rx.recv() {
                Ok(Ok(thread_id)) => thread_id,
                Ok(Err(error)) => {
                    let _ = thread.join();
                    return Err(error);
                }
                Err(error) => {
                    let _ = thread.join();
                    return Err(format!("Hook thread did not initialize: {error}"));
                }
            };
            Ok(Self {
                thread_id,
                thread: Some(thread),
            })
        }

        pub fn stop(&mut self) -> Result<(), String> {
            let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
            if posted == 0 {
                return Err(format!("Could not stop hook thread (Win32 {})", unsafe {
                    GetLastError()
                }));
            }
            self.join()
        }

        fn join(&mut self) -> Result<(), String> {
            self.thread
                .take()
                .ok_or_else(|| "Hook thread was already joined".to_owned())?
                .join()
                .map_err(|_| "Hook thread panicked".to_owned())?
        }
    }

    impl Drop for HookWorker {
        fn drop(&mut self) {
            if let Some(thread) = self.thread.take() {
                let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
                if posted != 0 {
                    let _ = thread.join();
                }
            }
        }
    }

    fn hook_thread(
        mut context: Box<HookContext>,
        ready: mpsc::SyncSender<Result<u32, String>>,
    ) -> Result<(), String> {
        unsafe {
            // Create this thread's message queue before the owner can post WM_QUIT.
            let mut message: MSG = std::mem::zeroed();
            PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_NOREMOVE);
            let thread_id = GetCurrentThreadId();
            let context_ptr = &mut *context as *mut HookContext;
            CONTEXT.store(context_ptr, Ordering::Release);
            let hook =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_callback), ptr::null_mut(), 0);
            if hook.is_null() {
                CONTEXT.store(ptr::null_mut(), Ordering::Release);
                let error = format!("SetWindowsHookExW failed (Win32 {})", GetLastError());
                let _ = ready.send(Err(error.clone()));
                return Err(error);
            }
            if ready.send(Ok(thread_id)).is_err() {
                UnhookWindowsHookEx(hook);
                CONTEXT.store(ptr::null_mut(), Ordering::Release);
                return Ok(());
            }
            loop {
                let result = GetMessageW(&mut message, ptr::null_mut(), 0, 0);
                if result <= 0 {
                    break;
                }
            }
            let unhooked = UnhookWindowsHookEx(hook);
            CONTEXT.store(ptr::null_mut(), Ordering::Release);
            if unhooked == 0 {
                return Err(format!(
                    "UnhookWindowsHookEx failed (Win32 {})",
                    GetLastError()
                ));
            }
        }
        drop(context);
        Ok(())
    }

    unsafe extern "system" fn keyboard_callback(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let hook = CONTEXT.load(Ordering::Acquire);
        if code >= 0 && !hook.is_null() {
            let context = &mut *hook;
            let event = &*(lparam as *const KBDLLHOOKSTRUCT);
            let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let up = matches!(wparam as u32, WM_KEYUP | WM_SYSKEYUP);
            if down || up {
                let modifiers = current_modifiers(event.vkCode, down);
                let extended = event.flags & LLKHF_EXTENDED != 0;
                for binding in context.bindings.iter().filter(|binding| {
                    binding.vk == event.vkCode
                        && binding.extended.is_none_or(|expected| expected == extended)
                }) {
                    if down && binding.modifiers == modifiers {
                        if context.pressed_bindings.insert((binding.vk, extended)) {
                            let command = NativeCommand {
                                service: context.service.clone(),
                                label: binding.label,
                                name: binding.name,
                            };
                            if context.commands.try_send(command).is_err() {
                                context.drops.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    } else if up {
                        context.pressed_bindings.remove(&(binding.vk, extended));
                    }
                }
            }
        }
        CallNextHookEx(ptr::null_mut(), code, wparam, lparam)
    }

    fn current_modifiers(current_vk: u32, down: bool) -> u8 {
        let mut modifiers = 0;
        if modifier_down(
            current_vk,
            down,
            &[VK_LSHIFT as u32, VK_RSHIFT as u32],
            VK_SHIFT as u32,
        ) {
            modifiers |= MOD_SHIFT;
        }
        if modifier_down(
            current_vk,
            down,
            &[VK_LCONTROL as u32, VK_RCONTROL as u32],
            VK_CONTROL as u32,
        ) {
            modifiers |= MOD_CONTROL;
        }
        if modifier_down(
            current_vk,
            down,
            &[VK_LMENU as u32, VK_RMENU as u32],
            VK_MENU as u32,
        ) {
            modifiers |= MOD_ALT;
        }
        if modifier_down(current_vk, down, &[VK_LWIN as u32, VK_RWIN as u32], 0) {
            modifiers |= MOD_SUPER;
        }
        modifiers
    }

    fn modifier_down(current_vk: u32, down: bool, sides: &[u32], generic: u32) -> bool {
        if current_vk == generic && generic != 0 {
            return down || sides.iter().any(|vk| async_down(*vk));
        }
        sides.iter().any(|vk| {
            if current_vk == *vk {
                down
            } else {
                async_down(*vk)
            }
        })
    }

    fn async_down(vk: u32) -> bool {
        unsafe { GetAsyncKeyState(vk as i32) < 0 }
    }

    fn vk_code(code: tauri_plugin_global_shortcut::Code) -> Result<(u32, Option<bool>), String> {
        let name = code.to_string().to_ascii_uppercase();
        let value = match name.as_str() {
            "BACKQUOTE" => 0xC0,
            "BACKSLASH" => 0xDC,
            "BRACKETLEFT" => 0xDB,
            "BRACKETRIGHT" => 0xDD,
            "PAUSE" => 0x13,
            "COMMA" => 0xBC,
            "EQUAL" => 0xBB,
            "MINUS" => 0xBD,
            "PERIOD" => 0xBE,
            "QUOTE" => 0xDE,
            "SEMICOLON" => 0xBA,
            "SLASH" => 0xBF,
            "BACKSPACE" => 0x08,
            "CAPSLOCK" => 0x14,
            "ENTER" => 0x0D,
            "SPACE" => 0x20,
            "TAB" => 0x09,
            "DELETE" => 0x2E,
            "END" => 0x23,
            "HOME" => 0x24,
            "INSERT" => 0x2D,
            "PAGEDOWN" => 0x22,
            "PAGEUP" => 0x21,
            "PRINTSCREEN" => 0x2C,
            "SCROLLLOCK" => 0x91,
            "ARROWDOWN" => 0x28,
            "ARROWLEFT" => 0x25,
            "ARROWRIGHT" => 0x27,
            "ARROWUP" => 0x26,
            "NUMLOCK" => 0x90,
            "NUMPAD0" => 0x60,
            "NUMPAD1" => 0x61,
            "NUMPAD2" => 0x62,
            "NUMPAD3" => 0x63,
            "NUMPAD4" => 0x64,
            "NUMPAD5" => 0x65,
            "NUMPAD6" => 0x66,
            "NUMPAD7" => 0x67,
            "NUMPAD8" => 0x68,
            "NUMPAD9" => 0x69,
            "NUMPADADD" => 0x6B,
            "NUMPADDECIMAL" => 0x6E,
            "NUMPADDIVIDE" => 0x6F,
            "NUMPADENTER" => 0x0D,
            "NUMPADEQUAL" => 0x92,
            "NUMPADMULTIPLY" => 0x6A,
            "NUMPADSUBTRACT" => 0x6D,
            "ESCAPE" => 0x1B,
            "AUDIOVOLUMEDOWN" => 0xAE,
            "AUDIOVOLUMEUP" => 0xAF,
            "AUDIOVOLUMEMUTE" => 0xAD,
            "MEDIAPLAY" | "MEDIAPAUSE" | "MEDIAPLAYPAUSE" => 0xB3,
            "MEDIASTOP" => 0xB2,
            "MEDIATRACKNEXT" => 0xB0,
            "MEDIATRACKPREVIOUS" => 0xB1,
            _ if name.starts_with("KEY") && name.len() == 4 => name.as_bytes()[3] as u32,
            _ if name.starts_with("DIGIT") && name.len() == 6 => name.as_bytes()[5] as u32,
            _ if name.starts_with('F') => name[1..]
                .parse::<u32>()
                .ok()
                .filter(|number| (1..=24).contains(number))
                .map(|number| 0x6F + number)
                .ok_or_else(|| format!("Unsupported Windows key: {name}"))?,
            _ => return Err(format!("Unsupported Windows key: {name}")),
        };
        let extended = match name.as_str() {
            "ENTER" => Some(false),
            "NUMPADENTER" => Some(true),
            _ => None,
        };
        Ok((value, extended))
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    use std::sync::atomic::AtomicU64;

    pub struct HookWorker;

    impl HookWorker {
        pub fn start(
            _: Vec<Binding>,
            _: Service,
            _: tokio::sync::mpsc::Sender<NativeCommand>,
            _: Arc<AtomicU64>,
        ) -> Result<Self, String> {
            Err("WH_KEYBOARD_LL is supported only on Windows".into())
        }

        pub fn stop(&mut self) -> Result<(), String> {
            Ok(())
        }
    }
}

pub use platform::HookWorker;
