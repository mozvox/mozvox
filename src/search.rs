//! Matches search queries against track names forgivingly: text is folded
//! (case, accents, Turkish dotless i, ß, Cyrillic and Greek transliterated to
//! Latin, Persian and Arabic letter variants unified) on both sides, and
//! words may differ by a typo or two.

use unicode_normalization::UnicodeNormalization;

/// Characters that folding by decomposition doesn't reach.
fn letter(c: char) -> Option<&'static str> {
    Some(match c {
        // Latin
        'ı' => "i",
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'ø' => "o",
        'ł' => "l",
        'đ' => "d",
        'ð' => "d",
        'þ' => "th",
        'ŧ' => "t",
        'ħ' => "h",
        // Cyrillic (Russian, Ukrainian, Belarusian, Serbian)
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' => "g",
        'ґ' => "g",
        'д' => "d",
        'е' => "e",
        'ё' => "e",
        'є' => "ye",
        'ж' => "zh",
        'з' => "z",
        'и' => "i",
        'і' => "i",
        'ї' => "yi",
        'й' => "y",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' => "n",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' => "u",
        'ў' => "u",
        'ф' => "f",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "shch",
        'ъ' => "",
        'ы' => "y",
        'ь' => "",
        'э' => "e",
        'ю' => "yu",
        'я' => "ya",
        'ђ' => "dj",
        'ј' => "j",
        'љ' => "lj",
        'њ' => "nj",
        'ћ' => "c",
        'џ' => "dz",
        // Greek (accents go with decomposition)
        'α' => "a",
        'β' => "v",
        'γ' => "g",
        'δ' => "d",
        'ε' => "e",
        'ζ' => "z",
        'η' => "i",
        'θ' => "th",
        'ι' => "i",
        'κ' => "k",
        'λ' => "l",
        'μ' => "m",
        'ν' => "n",
        'ξ' => "x",
        'ο' => "o",
        'π' => "p",
        'ρ' => "r",
        'σ' => "s",
        'ς' => "s",
        'τ' => "t",
        'υ' => "y",
        'φ' => "f",
        'χ' => "ch",
        'ψ' => "ps",
        'ω' => "o",
        // Persian and Arabic: one form for letters written two ways
        'ي' => "ی",
        'ى' => "ی",
        'ئ' => "ی",
        'ك' => "ک",
        'ة' => "ه",
        'ۀ' => "ه",
        'أ' => "ا",
        'إ' => "ا",
        'آ' => "ا",
        'ٱ' => "ا",
        'ؤ' => "و",
        'ـ' => "",
        _ => return None,
    })
}

fn is_mark(c: char) -> bool {
    // Combining marks (Mn): accents, harakat.
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7
        | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8
        | 0x06EA..=0x06ED | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Turns text into its search form.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for r in s.to_lowercase().nfkd() {
        match r {
            _ if is_mark(r) => {}
            '۰'..='۹' => out.push((b'0' + (r as u32 - '۰' as u32) as u8) as char), // Persian digits
            '٠'..='٩' => out.push((b'0' + (r as u32 - '٠' as u32) as u8) as char), // Arabic-Indic digits
            _ => match letter(r) {
                Some(m) => out.push_str(m),
                None => out.push(r),
            },
        }
    }
    out
}

/// Splits folded text into words (letters and digits).
pub fn words(folded: &str) -> Vec<String> {
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// A text prepared for matching many queries.
pub struct Index {
    folded: String,
    words: Vec<Vec<char>>,
}

impl Index {
    /// Prepares text (e.g. a track's title, artist, album and file name).
    pub fn new(text: &str) -> Index {
        let folded = fold(text);
        let words = words(&folded).iter().map(|w| w.chars().collect()).collect();
        Index { folded, words }
    }
}

/// A search prepared for matching; an empty query matches everything.
pub struct Query(Vec<String>);

impl Query {
    pub fn new(q: &str) -> Query {
        Query(words(&fold(q)))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether every word of the query is in the text: exactly (as part of the
    /// text) or, for words of 4 letters or more, with a typo (one edit; two
    /// from 8 letters). The second value is false when a typo was needed.
    pub fn matches(&self, ix: &Index) -> (bool, bool) {
        let mut exact = true;
        for w in &self.0 {
            if ix.folded.contains(w.as_str()) {
                continue;
            }
            if !fuzzy(w, &ix.words) {
                return (false, false);
            }
            exact = false;
        }
        (true, exact)
    }
}

/// Whether `w` is within its allowed edits of a word, or of the start of a
/// word (for words still being typed).
fn fuzzy(w: &str, words: &[Vec<char>]) -> bool {
    let rw: Vec<char> = w.chars().collect();
    let allowed = match rw.len() {
        n if n >= 8 => 2,
        n if n >= 4 => 1,
        _ => return false,
    };
    words.iter().any(|rh| {
        distance(&rw, rh, allowed) <= allowed
            || (rh.len() > rw.len() && distance(&rw, &rh[..rw.len()], allowed) <= allowed)
    })
}

/// The Damerau-Levenshtein (optimal string alignment) edit distance, stopping
/// early once it exceeds `limit`.
fn distance(a: &[char], b: &[char], limit: usize) -> usize {
    if a.len().abs_diff(b.len()) > limit {
        return limit + 1;
    }
    let mut prev2 = vec![0usize; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        let mut best = cur[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                cur[j] = cur[j].min(prev2[j - 2] + 1);
            }
            best = best.min(cur[j]);
        }
        if best > limit {
            return limit + 1;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(q: &str, text: &str) -> (bool, bool) {
        Query::new(q).matches(&Index::new(text))
    }

    #[test]
    fn folds_case_accents_and_scripts() {
        assert_eq!(fold("Café ÉCOLE"), "cafe ecole");
        assert_eq!(fold("Straße"), "strasse");
        assert_eq!(fold("Привет"), "privet");
        assert_eq!(fold("Ελλάδα"), "ellada");
        assert_eq!(fold("كتاب"), fold("کتاب"));
        assert_eq!(fold("۱۲۳"), "123");
    }

    #[test]
    fn exact_and_typo() {
        assert_eq!(m("cafe", "Le Café du Monde"), (true, true));
        assert_eq!(m("caffe", "Le Café du Monde"), (true, false)); // one typo
        assert_eq!(m("xyzzy", "Le Café du Monde"), (false, false));
        assert_eq!(m("mondo", "Le Café du Monde"), (true, false)); // one typo, 5 letters
        assert_eq!(m("xyz", "abc"), (false, false));
        assert_eq!(m("", "anything"), (true, true));
    }

    #[test]
    fn short_words_need_to_match_exactly() {
        assert_eq!(m("abd", "abc"), (false, false));
    }

    #[test]
    fn words_still_being_typed_match_a_prefix_with_a_typo() {
        assert_eq!(m("chiptnue", "chiptune anthem"), (true, false));
    }

    #[test]
    fn distance_counts_transpositions_once() {
        let a: Vec<char> = "tune".chars().collect();
        let b: Vec<char> = "tnue".chars().collect();
        assert_eq!(distance(&a, &b, 2), 1);
    }
}
