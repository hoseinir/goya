//! Persian text normalization: letters, ZWNJ (نیم‌فاصله), punctuation, digits.
use once_cell::sync::Lazy;
use regex::Regex;

const ZWNJ: &str = "\u{200C}";

static RE_MI: Lazy<Regex> = Lazy::new(|| Regex::new(r"(^|[\s\u{200C}])(ن?می) +(\p{Arabic})").unwrap());
static RE_PLURAL: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(\p{Arabic}) +(های|هایی|هایم|هایت|هایش|هایمان|هایتان|هایشان|هامون|هاتون|هاشون)($|[\s.،؟!؛:)])").unwrap()
});
/// Bare «ها» is only a plural suffix when more words follow it. At the end of a clause it is
/// almost always the colloquial emphasis particle («مواظب باش ها»، «فردا میام ها») and must stay separate.
static RE_PLURAL_HA: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\p{Arabic}) +(ها)( +\p{Arabic})").unwrap());
static RE_PLURAL_GLUED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(\p{Arabic}ه)(ها|های|هایی)($|[\s.،؟!؛:)])").unwrap());
static RE_TAR: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(\p{Arabic}{2,}) +(تر|ترین|تری)($|[\s.،؟!؛:)])").unwrap());
static RE_HEH_SUFFIX: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(\p{Arabic}ه) +(ای|ام|ات|اش|اید|ایم|اند)($|[\s.،؟!؛:)])").unwrap());
static RE_SPACE_BEFORE_PUNCT: Lazy<Regex> = Lazy::new(|| Regex::new(r" +([،؛؟.!:])").unwrap());
static RE_SPACE_AFTER_PUNCT: Lazy<Regex> = Lazy::new(|| Regex::new(r"([،؛؟!])(\p{Arabic}|[A-Za-z])").unwrap());
static RE_MULTI_SPACE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[ \t]{2,}").unwrap());
static RE_PERSIAN_QMARK: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\p{Arabic}[\u{200C}]?) *\?").unwrap());
static RE_PERSIAN_COMMA: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\p{Arabic}) *,").unwrap());
static RE_PERSIAN_SEMI: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\p{Arabic}) *;").unwrap());

fn replace_all_repeat(re: &Regex, s: String, rep: &str) -> String {
    // run twice to catch overlapping matches like "می‌رم می‌رم"
    let once = re.replace_all(&s, rep).to_string();
    re.replace_all(&once, rep).to_string()
}

pub fn normalize(input: &str, digits: &str) -> String {
    let mut s: String = input
        .chars()
        .filter_map(|c| match c {
            'ي' | 'ى' => Some('ی'),
            'ك' => Some('ک'),
            'ۀ' => Some('ه'),
            'أ' | 'إ' => Some('ا'),
            'ـ' => None, // tatweel
            // Strip ALL Arabic diacritics & tanwin (ً ٌ ٍ َ ُ ِ ّ ْ ٰ etc.) so words read naturally like human typing (مثلا، صرفا، واقعا)
            '\u{064B}'..='\u{065F}' | '\u{0670}' => None,
            _ => Some(c),
        })
        .collect();

    // punctuation in Persian context
    s = RE_PERSIAN_QMARK.replace_all(&s, "$1؟").to_string();
    s = RE_PERSIAN_COMMA.replace_all(&s, "$1،").to_string();
    s = RE_PERSIAN_SEMI.replace_all(&s, "$1،").to_string();
    // Replace robotic semicolons / em-dashes with lighter human punctuation
    s = s.replace('؛', "،").replace('—', " - ").replace('–', " - ");

    // ZWNJ rules
    s = replace_all_repeat(&RE_MI, s, &format!("$1$2{ZWNJ}$3"));
    s = replace_all_repeat(&RE_PLURAL, s, &format!("$1{ZWNJ}$2$3"));
    s = replace_all_repeat(&RE_PLURAL_HA, s, &format!("$1{ZWNJ}$2$3"));
    s = replace_all_repeat(&RE_PLURAL_GLUED, s, &format!("$1{ZWNJ}$2$3"));
    s = replace_all_repeat(&RE_TAR, s, &format!("$1{ZWNJ}$2$3"));
    s = replace_all_repeat(&RE_HEH_SUFFIX, s, &format!("$1{ZWNJ}$2$3"));

    // spacing around punctuation
    s = RE_SPACE_BEFORE_PUNCT.replace_all(&s, "$1").to_string();
    s = RE_SPACE_AFTER_PUNCT.replace_all(&s, "$1 $2").to_string();
    s = RE_MULTI_SPACE.replace_all(&s, " ").to_string();

    s = convert_digits(&s, digits);
    s.trim().to_string()
}

fn convert_digits(s: &str, mode: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        let latin_val = match c {
            '۰'..='۹' => Some(c as u32 - '۰' as u32),
            '٠'..='٩' => Some(c as u32 - '٠' as u32),
            '0'..='9' => Some(c as u32 - '0' as u32),
            _ => None,
        };
        match latin_val {
            None => out.push(c),
            Some(v) => {
                if mode == "persian" {
                    // keep digits that are part of Latin tokens (GPT-4o, v2, iPhone 15 stays readable)
                    let prev = chars[..i].iter().rev().find(|&&c| !c.is_ascii_digit() && !('۰'..='۹').contains(&c));
                    let glued_latin = matches!(prev, Some(p) if p.is_ascii_alphabetic() || *p == '-')
                        && i > 0
                        && !chars[i - 1].is_whitespace();
                    if glued_latin {
                        out.push(char::from_digit(v, 10).unwrap());
                    } else {
                        out.push(char::from_u32('۰' as u32 + v).unwrap());
                    }
                } else {
                    out.push(char::from_digit(v, 10).unwrap());
                }
            }
        }
    }
    out
}

pub fn has_persian(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

/// If a mostly-Persian text starts with a Latin word, many LTR text fields would lay the line
/// out left-to-right. A leading RIGHT-TO-LEFT MARK fixes the paragraph direction invisibly.
pub fn fix_rtl(s: &str) -> String {
    if !has_persian(s) {
        return s.to_string();
    }
    let first_strong = s.chars().find(|c| c.is_alphabetic());
    match first_strong {
        Some(c) if c.is_ascii_alphabetic() => format!("\u{200F}{s}"),
        _ => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basics() {
        assert_eq!(normalize("مي خواهم", "latin"), "می\u{200C}خواهم");
        assert_eq!(normalize("خانه ها رو دیدم", "latin"), "خانه\u{200C}ها رو دیدم");
        assert_eq!(normalize("کتاب های من", "latin"), "کتاب\u{200C}های من");
        // colloquial emphasis «ها» stays a separate word
        assert_eq!(normalize("مواظب باش ها", "latin"), "مواظب باش ها");
        assert_eq!(normalize("حواست باشه ها، دیر نکنی", "latin"), "حواست باشه ها، دیر نکنی");
        assert_eq!(normalize("فردا میام ها!", "latin"), "فردا میام ها!");
        assert_eq!(normalize("خانهها را دیدم", "latin"), "خانه\u{200C}ها را دیدم");
        assert_eq!(normalize("چطوري ?", "latin"), "چطوری؟");
        assert_eq!(normalize("سلام , خوبی", "latin"), "سلام، خوبی");
        assert_eq!(normalize("۱۲ تا ChatGPT", "latin"), "12 تا ChatGPT");
        assert_eq!(normalize("12 تا GPT-4o", "persian"), "۱۲ تا GPT-4o");
        assert_eq!(normalize("بزرگ تر", "latin"), "بزرگ\u{200C}تر");
        assert_eq!(normalize("نمی دونم", "latin"), "نمی\u{200C}دونم");
        assert_eq!(normalize("مثلاً صرفاً واقعاً اِستفادهِ", "latin"), "مثلا صرفا واقعا استفاده");
    }
}
