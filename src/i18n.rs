//! 极简中英双语支持。
//!
//! egui 本身没有 i18n 层：控件只接受运行时字符串，因此"翻译"只需要在调用点
//! 按当前语言选择一个字面量。本项目采用"双写表"方案：同一个调用点同时给出
//! 中文和英文，编译期即可保证不会漏翻，也不需要维护 key 文件。
//!
//! 当前语言存放在进程级原子变量中，这样采集线程、调试线程等后台代码也能直接
//! 使用 [`tr!`]，不必把 `Lang` 逐层传进 worker。
//!
//! ```text
//! ui.button(tr!("采集", "Acquire"));
//! ui.label(tr!("已采集 {} 个变量", "Collected {} variables", count));
//! ```

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

/// 界面语言。
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    /// 简体中文。
    #[default]
    Zh = 0,
    /// English.
    En = 1,
}

impl Lang {
    /// 返回另一门语言，用于语言切换按钮。
    pub const fn other(self) -> Self {
        match self {
            Self::Zh => Self::En,
            Self::En => Self::Zh,
        }
    }

    /// 按语言选择静态文案。返回 `&'static str`，因此可以直接满足
    /// [`crate::ui::plugin::MemRWPlugin::title`] 等要求 `'static` 的签名。
    pub const fn text(self, zh: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }
}

/// 0 = [`Lang::Zh`]，1 = [`Lang::En`]。
static CURRENT_LANG: AtomicU8 = AtomicU8::new(Lang::Zh as u8);

/// 当前界面语言。
pub fn lang() -> Lang {
    match CURRENT_LANG.load(Ordering::Acquire) {
        value if value == Lang::En as u8 => Lang::En,
        _ => Lang::Zh,
    }
}

/// 设置当前界面语言。调用方负责随后触发一次重绘。
pub fn set_lang(lang: Lang) {
    CURRENT_LANG.store(lang as u8, Ordering::Release);
}

#[cfg(test)]
pub fn with_lang<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    use std::sync::{Mutex, OnceLock};

    static TEST_LANG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = TEST_LANG_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let previous = self::lang();
    set_lang(lang);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    set_lang(previous);
    match result {
        Ok(value) => value,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

/// 编译期检查静态文案里是否残留 `{`。
///
/// [`tr!`] 的静态分支不做格式化，若文案里写了 `{}` 却忘记传参，界面会直接显示
/// 花括号。这里在编译期把它变成错误，避免这种静默 bug。
pub const fn has_brace(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            return true;
        }
        i += 1;
    }
    false
}

/// 取当前语言下的文案。
///
/// * [`tr!("中文", "English")`](tr) —— 返回 `&'static str`，零分配；文案里
///   **不能**含 `{`（有则编译失败，提示你传参）。
/// * [`tr!("共 {} 项", "{} items", count)`](tr) —— 返回 `String`，支持任意
///   `format!` 语法。
#[macro_export]
macro_rules! tr {
    ($zh:literal, $en:literal $(,)?) => {{
        const _: () = assert!(
            !$crate::i18n::has_brace($zh) && !$crate::i18n::has_brace($en),
            "tr! 静态文案不能包含花括号占位符：请显式传入 format 参数"
        );
        $crate::i18n::lang().text($zh, $en)
    }};
    ($zh:literal, $en:literal, $($arg:tt)+) => {
        match $crate::i18n::lang() {
            $crate::i18n::Lang::Zh => format!($zh, $($arg)+),
            $crate::i18n::Lang::En => format!($en, $($arg)+),
        }
    };
}

#[cfg(test)]
mod tests {
    use super::{Lang, has_brace};

    #[test]
    fn lang_selects_the_matching_literal() {
        assert_eq!(Lang::Zh.text("采集", "Acquire"), "采集");
        assert_eq!(Lang::En.text("采集", "Acquire"), "Acquire");
    }

    #[test]
    fn lang_toggles_between_the_two_variants() {
        assert_eq!(Lang::Zh.other(), Lang::En);
        assert_eq!(Lang::En.other(), Lang::Zh);
    }

    #[test]
    fn lang_round_trips_through_json() {
        for lang in [Lang::Zh, Lang::En] {
            let json = serde_json::to_string(&lang).expect("serialize lang");
            let parsed: Lang = serde_json::from_str(&json).expect("deserialize lang");
            assert_eq!(parsed, lang);
        }
        assert_eq!(serde_json::to_string(&Lang::En).unwrap(), "\"en\"");
    }

    #[test]
    fn has_brace_ignores_unicode_escapes_and_static_trailing_comma_works() {
        assert!(!has_brace("plain text \u{2014}"));
        assert!(has_brace("value: {}"));
        let label: &'static str = crate::tr!("采集", "Acquire",);
        assert!(matches!(label, "采集" | "Acquire"));
    }

    #[test]
    fn with_lang_isolates_and_restores_global_language() {
        super::with_lang(Lang::En, || {
            assert_eq!(super::lang(), Lang::En);
            assert_eq!(crate::tr!("采集", "Acquire"), "Acquire");
        });
        super::with_lang(Lang::Zh, || {
            assert_eq!(super::lang(), Lang::Zh);
            assert_eq!(crate::tr!("采集", "Acquire"), "采集");
        });
    }
}
