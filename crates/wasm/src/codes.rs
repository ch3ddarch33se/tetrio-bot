//! The key names a binding may use: the `KeyboardEvent.code` values of the UI Events KeyboardEvent code Values
//! specification (W3C), plus F13–F24, which browsers report as well. A misspelt name ("Arrowleft") could never be
//! pressed, so `validate_controls` refuses it.

use tb_engine::realtime::Controls;

#[rustfmt::skip]
const CODES: &[&str] = &[
    // writing system keys
    "Backquote", "Backslash", "BracketLeft", "BracketRight", "Comma", "Digit0", "Digit1", "Digit2", "Digit3",
    "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9", "Equal", "IntlBackslash", "IntlRo", "IntlYen",
    "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL", "KeyM", "KeyN",
    "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX", "KeyY", "KeyZ", "Minus",
    "Period", "Quote", "Semicolon", "Slash",
    // functional keys
    "AltLeft", "AltRight", "Backspace", "CapsLock", "ContextMenu", "ControlLeft", "ControlRight", "Enter",
    "MetaLeft", "MetaRight", "ShiftLeft", "ShiftRight", "Space", "Tab", "Convert", "KanaMode", "Lang1", "Lang2",
    "Lang3", "Lang4", "Lang5", "NonConvert",
    // control pad, arrow pad
    "Delete", "End", "Help", "Home", "Insert", "PageDown", "PageUp", "ArrowDown", "ArrowLeft", "ArrowRight",
    "ArrowUp",
    // numpad
    "NumLock", "Numpad0", "Numpad1", "Numpad2", "Numpad3", "Numpad4", "Numpad5", "Numpad6", "Numpad7", "Numpad8",
    "Numpad9", "NumpadAdd", "NumpadBackspace", "NumpadClear", "NumpadClearEntry", "NumpadComma", "NumpadDecimal",
    "NumpadDivide", "NumpadEnter", "NumpadEqual", "NumpadHash", "NumpadMemoryAdd", "NumpadMemoryClear",
    "NumpadMemoryRecall", "NumpadMemoryStore", "NumpadMemorySubtract", "NumpadMultiply", "NumpadParenLeft",
    "NumpadParenRight", "NumpadStar", "NumpadSubtract",
    // function section
    "Escape", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24", "Fn", "FnLock", "PrintScreen", "ScrollLock",
    "Pause",
    // media keys
    "BrowserBack", "BrowserFavorites", "BrowserForward", "BrowserHome", "BrowserRefresh", "BrowserSearch",
    "BrowserStop", "Eject", "LaunchApp1", "LaunchApp2", "LaunchMail", "MediaPlayPause", "MediaSelect", "MediaStop",
    "MediaTrackNext", "MediaTrackPrevious", "Power", "Sleep", "AudioVolumeDown", "AudioVolumeMute",
    "AudioVolumeUp", "WakeUp",
    // legacy, non-standard and special keys
    "Hyper", "Super", "Turbo", "Abort", "Resume", "Suspend", "Again", "Copy", "Cut", "Find", "Open", "Paste",
    "Props", "Select", "Undo", "Hiragana", "Katakana",
];

/// One message per bound name that is not a key code, in the style of `Controls::validate`.
pub fn unknown(c: &Controls) -> Vec<String> {
    c.keys
        .iter()
        .flat_map(|(key, codes)| codes.iter().map(move |code| (key, code)))
        .filter(|(_, code)| !CODES.contains(&code.as_str()))
        .map(|(key, code)| {
            format!(
                "keys.{}: \"{code}\" is not a key code (allowed: KeyboardEvent.code names such as ArrowLeft, \
                 KeyZ, Digit1, Space, ShiftLeft)",
                key.name()
            )
        })
        .collect()
}
