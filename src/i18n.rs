use std::sync::atomic::{AtomicU8, Ordering};

/// 界面语言。数值用于全局原子存储。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    Zh = 0,
    En = 1,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Lang::Zh => "中文",
            Lang::En => "English",
        }
    }

    pub fn switch_label(self) -> &'static str {
        match self {
            Lang::Zh => "English",
            Lang::En => "中文",
        }
    }

    pub fn from_code(value: &str) -> Option<Lang> {
        match value.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh_cn" | "cn" | "chinese" => Some(Lang::Zh),
            "en" | "en-us" | "en_us" | "english" => Some(Lang::En),
            _ => None,
        }
    }

    /// 参数与界面语言共用同一格式。选择中文时返回中文，否则返回英文。
    pub fn pick(self, zh: &'static str, en: &'static str) -> &'static str {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }

    pub fn system() -> Lang {
        let mut best_zh = false;
        // GetUserDefaultUILanguage: 2052 为简体中文，1028 为繁体，31748 等也按中文处理。
        let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        let primary = id & 0x3ff;
        if primary == 0x04 {
            best_zh = true;
        }
        if best_zh {
            Lang::Zh
        } else {
            Lang::En
        }
    }

    pub fn current() -> Lang {
        match CURRENT.load(Ordering::Relaxed) {
            0 => Lang::Zh,
            _ => Lang::En,
        }
    }

    pub fn set_current(self) {
        CURRENT.store(self as u8, Ordering::Relaxed);
    }
}

pub fn tr(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
    lang.pick(zh, en)
}
