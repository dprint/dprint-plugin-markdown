use crate::parser::SPACES;
use std::borrow::Cow;

/// How many lines the text has beyond its first.
///
/// A line ends at a newline, at a carriage return written on its own, and at a
/// carriage return and the newline that follows it, which is one line ending
/// rather than two.
pub fn count_new_lines(text: &str) -> u32 {
  let bytes = text.as_bytes();
  let mut count = 0;
  for (index, byte) in bytes.iter().enumerate() {
    match byte {
      b'\n' => count += 1,
      b'\r' if bytes.get(index + 1) != Some(&b'\n') => count += 1,
      _ => {}
    }
  }
  count
}

/// Whether the character belongs to a script written without spaces between
/// its words, where a line break carries no meaning of its own.
///
/// Han, kana, and the punctuation and fullwidth forms written alongside them
/// qualify. Hangul does not: Korean is written with spaces between its words,
/// so a line break within it reads as one the way it does in English.
///
/// See <https://drafts.csswg.org/css-text-4/#line-break-transform>.
pub fn is_unspaced_script(c: char) -> bool {
  matches!(
    c as u32,
    // CJK radicals and Kangxi radicals
    0x2E80..=0x2FDF
    // CJK symbols and punctuation, hiragana, and katakana
    | 0x3000..=0x30FF
    // katakana phonetic extensions
    | 0x31F0..=0x31FF
    // CJK unified ideographs, and the extension and compatibility blocks
    | 0x3400..=0x4DBF
    | 0x4E00..=0x9FFF
    | 0xF900..=0xFAFF
    | 0x20000..=0x3FFFD
    // vertical forms, CJK compatibility forms, and small form variants
    | 0xFE10..=0xFE19
    | 0xFE30..=0xFE6F
    // fullwidth forms and halfwidth katakana, stopping before halfwidth hangul
    | 0xFF01..=0xFF9F
    | 0xFFE0..=0xFFE6
  )
}

/// Whether a line can't be broken before the character, which is what keeps
/// the marks that close or trail a phrase off the start of a line.
///
/// This is the part of Japanese line breaking (kinsoku shori) that every
/// renderer applies. See <https://www.w3.org/TR/jlreq/#characters_not_starting_a_line>.
pub fn forbids_line_break_before(c: char) -> bool {
  matches!(
    c,
    // marks that close or trail a phrase
    '、' | '。' | '，' | '．' | '：' | '；' | '？' | '！' | '‼' | '⁇' | '⁈' | '⁉'
    | '〕' | '〉' | '》' | '」' | '』' | '】' | '〙' | '〛' | '〞' | '〟' | '）'
    | '｝' | '］' | '｠' | '＞' | '»' | '›'
    // the middle dot, which separates the words within a phrase
    | '・'
    // the halfwidth forms of the same
    | '｡' | '｣' | '､' | '･'
    // iteration marks, which stand for the character before them
    | '々' | '〻' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ'
    // the marks that voice the character before them, combining or not
    | '゛' | '゜' | 'ﾞ' | 'ﾟ' | '\u{3099}' | '\u{309A}'
    // the prolonged sound marks and the small kana, which belong to the
    // syllable written before them
    | 'ー' | 'ｰ' | '〜' | '～'
    | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ゕ' | 'ゖ'
    | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ' | 'ヵ' | 'ヶ'
    // the small katakana written for the sounds of other languages
    | '\u{31F0}'..='\u{31FF}'
    // the halfwidth small kana
    | '\u{FF67}'..='\u{FF6F}'
  )
}

/// Whether a line can't be broken after the character, which is what keeps the
/// marks that open a phrase off the end of a line.
///
/// See <https://www.w3.org/TR/jlreq/#characters_not_ending_a_line>.
pub fn forbids_line_break_after(c: char) -> bool {
  matches!(
    c,
    '〔' | '〈' | '《' | '「' | '『' | '【' | '〘' | '〚' | '〝' | '（'
    | '｛' | '［' | '｟' | '＜' | '«' | '‹'
    // the halfwidth form of the same
    | '｢'
  )
}

/// Whether a line can be broken after the character when wrapping unspaced
/// scripts at clause punctuation (`wrapUnspacedScripts: "punctuation"`).
///
/// Includes fullwidth/halfwidth CJK clause punctuation and closing brackets or
/// quotes, so lines break at natural phrase boundaries rather than mid-word.
pub fn breaks_unspaced_clause_after(c: char) -> bool {
  matches!(
    c,
    '。'
      | '、'
      | '，'
      | '；'
      | '：'
      | '！'
      | '？'
      | '｡'
      | '､'
      | '｣'
      | '」'
      | '』'
      | '）'
      | '】'
      | '》'
      | '〕'
      | '〉'
      | '｝'
      | '］'
      | '〙'
      | '〛'
      | '｠'
      | '〞'
      | '〟'
  )
}

/// Whether the text would start a block of its own, or turn the line above it
/// into one, if it were moved to the start of a line. Such text can't be moved
/// there by wrapping without changing what the document means.
///
/// Takes the text from the word that would begin the line through to the end
/// of it, since what starts a block is decided by the whole line: `1.` opens a
/// list only when something follows it, and `|-|` turns the line above it into
/// a table header only in its entirety. That text can stop short of the end of
/// the line where another node is written after it, which is read through
/// `following_text` where it decides anything.
///
/// `word_can_be_left_alone` says whether the text after the first word can be
/// wrapped onto the line below and leave that word by itself, which is what
/// makes what the word would start on its own count as well. Where text isn't
/// being wrapped it can't, and holding the word back would only join lines the
/// document was written with.
pub fn starts_block_at_line_start(line_text: &str, following_text: &str, word_can_be_left_alone: bool) -> bool {
  let line_text = with_what_follows_a_marker(line_text, following_text);
  if crate::parser::starts_block_in_paragraph(line_text) {
    return true;
  }
  if !word_can_be_left_alone {
    return false;
  }
  crate::parser::starts_block_in_paragraph(leading_word(line_text)) || leading_block_words_end(following_text).is_some()
}

/// The text read on past its end when it's nothing but a list marker, which
/// opens a list only with something written after it on its line -- and that
/// can be another node (ex. the link of `* [a](b)`).
///
/// Only the first character after the marker is read, since that's all it
/// takes and the line can run on a long way past it.
fn with_what_follows_a_marker<'a>(line_text: &'a str, following_text: &'a str) -> &'a str {
  if leading_word(line_text).len() < line_text.len() || !is_list_word(line_text) {
    return line_text;
  }
  let Some(after) = following_text.get(line_text.len()..) else {
    return line_text;
  };
  let spaces = after.len() - after.trim_start_matches([' ', '\t']).len();
  let content_len = after[spaces..]
    .chars()
    .next()
    .filter(|c| !matches!(c, '\n' | '\r'))
    .map_or(0, char::len_utf8);
  &following_text[..line_text.len() + spaces + content_len]
}

/// The word the text begins with, which ends at the space after it -- a line
/// break included, since the text may run on past the end of the line. Only a
/// space breaks a word, so a tab is part of one.
fn leading_word(line_text: &str) -> &str {
  let end = line_text.find([' ', '\n', '\r']).unwrap_or(line_text.len());
  &line_text[..end]
}

/// How far the words the text begins with run, where some of those words would
/// start a block of their own on a line by themselves.
///
/// A thematic break and a table's delimiter row are written as several words
/// (ex. `* * *`), so neither the first word nor the whole line reads as one and
/// only the words in between do. A line break written within the run, or
/// directly after it, would leave them on a line of their own.
///
/// The line breaks already written count as the spaces they're read as, since
/// the words on either side of one can be brought together onto a line. What a
/// line begins with that belongs to the block rather than the text (ex. a block
/// quote's markers) is read past.
pub fn leading_block_words_end(text: &str) -> Option<usize> {
  // the characters those two are written with, which the first character of
  // almost every word rules out
  const MARKS: [char; 6] = ['*', '-', '_', '|', ':', '='];

  let mut line = String::new();
  let mut marks_end = 0;
  let mut starts_block = false;
  let mut ended_within_a_word = false;
  let mut characters = text.char_indices().peekable();
  while let Some((index, character)) = characters.next() {
    if MARKS.contains(&character) {
      line.push(character);
      marks_end = index + character.len_utf8();
      continue;
    }
    // a tab doesn't break a word, so the marks are within one
    if !matches!(character, ' ' | '\n' | '\r') {
      ended_within_a_word = true;
      break;
    }
    if matches!(character, '\n' | '\r') {
      // a line ending is one break however it's written
      if character == '\r' {
        characters.next_if(|(_, next)| *next == '\n');
      }
      // what a line begins with that belongs to the block rather than the text
      while characters.next_if(|(_, next)| matches!(next, ' ' | '>')).is_some() {}
      // a blank line ends the block, and what follows it is never brought up
      if characters.peek().is_some_and(|(_, next)| matches!(next, '\n' | '\r')) {
        break;
      }
    }
    // the line could end here, leaving the words before it on their own
    starts_block |= !line.is_empty() && crate::parser::starts_block_in_paragraph(&line);
    line.push(' ');
  }
  starts_block |= !ended_within_a_word && !line.is_empty() && crate::parser::starts_block_in_paragraph(&line);
  starts_block.then_some(marks_end)
}

/// Whether the text ends a sentence, which is where a line break is written
/// when text is wrapped by sentence.
///
/// Only the word the text ends with decides it. Markup and the marks that close
/// a phrase (ex. the `**` of `**Done.**`) are written after the terminator, so
/// the check looks past them.
pub fn ends_sentence(text: &str) -> bool {
  let text = text.trim_end();
  let word = text.rsplit([' ', '\n', '\t']).next().unwrap_or(text);
  // a script written without spaces between its words holds none for the word
  // to begin after, and the line may be broken between any two of its
  // characters, so the word that ends the text begins after the last of them.
  // Where one ends the text it is the word, since that is what a sentence of
  // that script ends with
  let word = match word.char_indices().rev().find(|(_, c)| is_unspaced_script(*c)) {
    Some((index, character)) if index + character.len_utf8() < word.len() => &word[index + character.len_utf8()..],
    _ => word,
  };
  let word = word.trim_end_matches(SENTENCE_TRAILING);
  let Some(last_char) = word.chars().next_back() else {
    return false;
  };
  if matches!(last_char, '!' | '?' | '…' | '‼' | '⁇' | '⁈' | '⁉') || ends_unspaced_script_sentence(last_char)
  {
    return true;
  }
  if last_char != '.' {
    return false;
  }
  // a run of periods is the one terminator, which is what an ellipsis is
  // written as, and a backslash before one only escapes it
  let stem = word.trim_end_matches('.').trim_end_matches('\\');
  // ex. `e.g.` or `U.S.`, whose periods belong to the word. Only a word written
  // in parts that short is one: a longer part makes it a domain or a file name
  // (ex. `example.com`), which a sentence ends with like any other word
  if stem.contains('.') && stem.split('.').all(|part| part.chars().count() <= 2) {
    return false;
  }
  // ex. the `J.` of a name, which is only an initial. A mark that combines with
  // a letter is written as part of it rather than as a letter of its own, and
  // an initial is written in an alphabet that has a case -- a word of a script
  // without one (ex. a single ideograph) is a whole word
  let mut letters = stem.chars().filter(|c| !is_combining_mark(*c));
  if matches!((letters.next(), letters.next()), (Some(letter), None) if letter.is_uppercase() || letter.is_lowercase())
  {
    return false;
  }
  // ex. the `1.` of a step written within a line, which is a marker rather
  // than the end of anything
  if !stem.is_empty() && stem.chars().all(|c| c.is_numeric()) {
    return false;
  }
  // an abbreviation is matched as it is written, so that the ordinary word a
  // shorter one spells (ex. `no` beside `No.`) still ends a sentence
  !ABBREVIATIONS.contains(&stem)
}

/// Whether the text could begin a sentence, which is what tells a period that
/// ends one apart from a period written in the middle of one.
pub fn starts_sentence(text: &str) -> bool {
  let word = text.split([' ', '\n', '\t']).next().unwrap_or(text);
  let word = word.trim_start_matches(SENTENCE_LEADING);
  match word.chars().next() {
    // a mark that closes or trails a phrase can't open one, and a line can't
    // even be broken before some of them
    Some(c) if SENTENCE_TRAILING.contains(&c) || forbids_line_break_before(c) => false,
    // a word that begins in lowercase carries on the sentence written before
    // it, whatever the word before it ended with
    Some(c) => !c.is_lowercase(),
    None => false,
  }
}

/// Whether the character ends a sentence of a script written without spaces
/// between its words, where there is no space for the line to be broken at.
pub fn ends_unspaced_script_sentence(c: char) -> bool {
  matches!(c, '。' | '！' | '？' | '｡')
}

/// The characters written after a sentence's terminator, which are the markup
/// that closes around it and the marks that close a phrase.
const SENTENCE_TRAILING: [char; 18] = [
  '*', '_', '~', '`', ')', ']', '}', '"', '\'', '»', '›', '”', '’', '）', '〕', '」', '』', '】',
];

/// The characters written before a sentence's first word, which are the markup
/// that opens around it and the marks that open a phrase.
const SENTENCE_LEADING: [char; 18] = [
  '*', '_', '~', '`', '(', '[', '{', '"', '\'', '«', '‹', '“', '‘', '（', '〔', '「', '『', '【',
];

/// The words whose trailing period doesn't end a sentence, written the way a
/// document writes them.
///
/// Only the ones written often enough in prose to be worth the false break are
/// listed. An abbreviation with a period within it (ex. `e.g.`) doesn't need
/// one, since the period inside it is what gives it away.
const ABBREVIATIONS: &[&str] = &[
  "Ch", "Co", "Corp", "Dept", "Dr", "Ed", "Eds", "Fig", "Figs", "Inc", "Jr", "Ltd", "Mr", "Mrs", "Ms", "No", "Nos",
  "Prof", "Sec", "Sr", "St", "Vol", "Vols", "al", "approx", "ca", "cf", "est", "etc", "pp", "resp", "vs",
];

/// Whether the character is a mark that combines with the character before it,
/// which is written as part of that character rather than as one of its own.
fn is_combining_mark(c: char) -> bool {
  matches!(
    c as u32,
    // combining diacritical marks, and the extended and supplement blocks
    0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF
    // combining diacritical marks for symbols, and the half marks
    | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
  )
}

/// Whether the text would start a block of its own if the word that begins it
/// were moved to the start of a line by wrapping.
///
/// A word that would become a list marker counts as well as what
/// [`starts_block_at_line_start`] finds, since the text that wraps onto the
/// line after the marker is what would turn it into a real one.
pub fn wrapping_word_starts_block(line_text: &str, following_text: &str, word_can_be_left_alone: bool) -> bool {
  // the first character rules out almost every word before the checks that
  // look further, which are done at every space of text being wrapped
  if !line_text.as_bytes().first().is_some_and(|b| can_begin_block_word(*b)) {
    return false;
  }
  is_list_word(leading_word(line_text)) || starts_block_at_line_start(line_text, following_text, word_can_be_left_alone)
}

/// Whether text beginning with the byte could start a block, which is every
/// character a block's marker begins with and the whitespace before one. A
/// byte outside of ascii could begin a number in another script, which an
/// ordered list's marker may be written with.
fn can_begin_block_word(byte: u8) -> bool {
  matches!(
    byte,
    b'>' | b'#' | b'`' | b'~' | b'<' | b'[' | b'=' | b'-' | b'_' | b'*' | b'+' | b'|' | b':' | b'0'
      ..=b'9' | b' ' | b'\t' | b'\n' | b'\r'
  ) || !byte.is_ascii()
}

/// Checks if the provided word is a word that could be a list.
/// Assumes the provided string is one word, which is to say it has no space
/// or line ending in it. Other whitespace (ex. a tab) may show up within a
/// word because only those two break one.
pub fn is_list_word(word: &str) -> bool {
  debug_assert!(!word.chars().any(|c| c == ' ' || c == '\n'));

  if word == "*" || word == "-" || word == "+" {
    true
  } else {
    let mut had_number = false;
    let mut had_end_char = false;
    for c in word.chars() {
      if had_end_char {
        return false;
      }

      if !had_number {
        if c.is_numeric() {
          had_number = true;
        } else {
          return false;
        }
      } else if !c.is_numeric() {
        if c == '.' || c == ')' {
          had_end_char = true;
        } else {
          return false;
        }
      }
    }

    had_end_char
  }
}

/// The number of blank lines that precede the position at `index`, counting no
/// further than `max` of them.
pub fn get_leading_blank_lines(index: usize, text: &str, in_block_quote: bool, max: u32) -> u32 {
  let mut newline_count = 0;
  // whether the character to the right of this one was a newline, which makes
  // a carriage return here the start of the line ending it already counted
  let mut after_newline = false;
  for c in text[0..index].chars().rev() {
    let ends_line = c == '\n' || (c == '\r' && !after_newline);
    after_newline = c == '\n';
    if ends_line {
      newline_count += 1;
      // the first line ending found is the one the line above ends with
      // rather than a blank line, so it takes one more than `max` of them
      // before the maximum is passed
      if newline_count > max {
        break;
      }
    } else if c == '\r' {
      continue;
    } else if in_block_quote && c == '>' {
      // a blank line inside a block quote is written as `>`, so skip the block
      // quote markers while looking for consecutive newlines
      continue;
    } else if !SPACES.contains(&c) {
      break;
    }
  }
  newline_count.saturating_sub(1)
}

/// Whether the text begins with a `<!-- directive -->` comment, whatever
/// whitespace it is written with.
pub fn is_ignore_comment(text: &str, directive: &str) -> bool {
  let Some(rest) = text.trim_start().strip_prefix("<!--") else {
    return false;
  };
  let Some(rest) = rest.trim_start().strip_prefix(directive) else {
    return false;
  };
  rest.trim_start().starts_with("-->")
}

/// Removes the indentation every line of the text shares.
pub fn unindent(text: &str) -> Cow<'_, str> {
  // a character that only looks like a space, such as a non-breaking one, is
  // text of the code rather than the indentation written before it
  let indent_of = |line: &str| line.chars().take_while(|c| SPACES.contains(c)).count();
  // a line that begins at the margin leaves nothing to take off any of them,
  // which is worth finding out before writing any of it out
  if text.split('\n').any(|line| indent_of(line) == 0) {
    return Cow::Borrowed(text);
  }

  let min_indent = text.split('\n').map(indent_of).min().unwrap_or(0);
  let mut result = String::with_capacity(text.len());
  for (index, line) in text.split('\n').enumerate() {
    if index > 0 {
      result.push('\n');
    }
    let mut characters = line.chars();
    for _ in 0..min_indent {
      characters.next();
    }
    result.push_str(characters.as_str());
  }
  Cow::Owned(result)
}

/// Takes up to `max` spaces off the start of each line, but no more than every
/// line that isn't blank starts with, so the lines keep their indentation
/// relative to each other where some of them didn't have that many to give.
pub fn strip_line_indents(text: &str, max: usize) -> Cow<'_, str> {
  let indent_of = |line: &str| line.len() - line.trim_start_matches(' ').len();
  let strip = text
    .split('\n')
    .filter(|line| !line.trim().is_empty())
    .map(indent_of)
    .min()
    .map_or(0, |indent| std::cmp::min(indent, max));
  if strip == 0 {
    return Cow::Borrowed(text);
  }
  let mut result = String::with_capacity(text.len());
  for (index, line) in text.split('\n').enumerate() {
    if index > 0 {
      result.push('\n');
    }
    result.push_str(&line[std::cmp::min(indent_of(line), strip)..]);
  }
  Cow::Owned(result)
}

#[cfg(test)]
mod test {
  use super::*;

  #[test]
  fn it_should_find_unspaced_scripts() {
    // han, hiragana, and katakana
    assert_eq!(is_unspaced_script('漢'), true);
    assert_eq!(is_unspaced_script('は'), true);
    assert_eq!(is_unspaced_script('カ'), true);
    // the punctuation and fullwidth forms written alongside them
    assert_eq!(is_unspaced_script('。'), true);
    assert_eq!(is_unspaced_script('，'), true);
    assert_eq!(is_unspaced_script('）'), true);
    // and the halfwidth forms of the kana and punctuation written with them
    assert_eq!(is_unspaced_script('ｶ'), true);
    assert_eq!(is_unspaced_script('｡'), true);
    // korean is written with spaces between its words
    assert_eq!(is_unspaced_script('한'), false);
    assert_eq!(is_unspaced_script('ᄀ'), false);
    // and neither is anything else
    assert_eq!(is_unspaced_script('a'), false);
    assert_eq!(is_unspaced_script(' '), false);
    assert_eq!(is_unspaced_script(','), false);
    assert_eq!(is_unspaced_script('é'), false);
  }

  #[test]
  fn it_should_find_characters_that_cant_start_a_line() {
    // marks that close or trail a phrase
    assert_eq!(forbids_line_break_before('。'), true);
    assert_eq!(forbids_line_break_before('、'), true);
    assert_eq!(forbids_line_break_before('」'), true);
    assert_eq!(forbids_line_break_before('）'), true);
    assert_eq!(forbids_line_break_before('・'), true);
    // the small kana and the marks that belong to the syllable before them
    assert_eq!(forbids_line_break_before('っ'), true);
    assert_eq!(forbids_line_break_before('ョ'), true);
    assert_eq!(forbids_line_break_before('ー'), true);
    assert_eq!(forbids_line_break_before('\u{3099}'), true);
    assert_eq!(forbids_line_break_before('\u{FF6F}'), true);
    // a line can start with anything else
    assert_eq!(forbids_line_break_before('あ'), false);
    assert_eq!(forbids_line_break_before('漢'), false);
    assert_eq!(forbids_line_break_before('「'), false);
    assert_eq!(forbids_line_break_before('a'), false);
  }

  #[test]
  fn it_should_find_characters_that_cant_end_a_line() {
    assert_eq!(forbids_line_break_after('「'), true);
    assert_eq!(forbids_line_break_after('（'), true);
    assert_eq!(forbids_line_break_after('【'), true);
    assert_eq!(forbids_line_break_after('｢'), true);
    // a line can end with anything else
    assert_eq!(forbids_line_break_after('」'), false);
    assert_eq!(forbids_line_break_after('。'), false);
    assert_eq!(forbids_line_break_after('漢'), false);
    assert_eq!(forbids_line_break_after('a'), false);
  }

  #[test]
  fn it_should_find_unspaced_clause_break_characters() {
    let clause_break_chars = [
      '。', '、', '，', '；', '：', '！', '？', '｡', '､', '｣', '」', '』', '）', '】', '》', '〕', '〉', '｝', '］',
      '〙', '〛', '｠', '〞', '〟',
    ];
    for c in clause_break_chars {
      assert!(breaks_unspaced_clause_after(c), "expected {c:?} to allow break after");
      assert!(
        is_unspaced_script(c) && forbids_line_break_before(c) && !forbids_line_break_after(c),
        "expected {c:?} to satisfy unspaced/kinsoku invariants"
      );
    }

    // every matched character in Unicode must belong to an unspaced script and
    // satisfy the kinsoku invariants
    for c in '\0'..=char::MAX {
      if breaks_unspaced_clause_after(c) {
        assert!(
          is_unspaced_script(c) && forbids_line_break_before(c) && !forbids_line_break_after(c),
          "expected {c:?} to satisfy unspaced/kinsoku invariants"
        );
      }
    }

    // opening brackets, middle dots, small kana, ideographs, ASCII & ambiguous punctuation
    let non_clause_break_chars = [
      '「', '『', '（', '【', '《', '〔', '〈', '｛', '［', '〘', '〚', '｟', '〝', '｢', '・', '･', 'っ', 'ァ', 'ー',
      '々', '漢', 'あ', 'カ', ',', '.', ';', ':', '!', '?', ')', ']', '“', '”', '—', '…',
    ];
    for c in non_clause_break_chars {
      assert!(
        !breaks_unspaced_clause_after(c),
        "expected {c:?} not to allow break after"
      );
    }
  }

  #[test]
  fn it_should_find_list_words() {
    assert_eq!(is_list_word("test"), false);
    assert_eq!(is_list_word("*"), true);
    assert_eq!(is_list_word("+"), true);
    assert_eq!(is_list_word("-"), true);
    assert_eq!(is_list_word("1."), true);
    assert_eq!(is_list_word("99."), true);
    assert_eq!(is_list_word("10)"), true);
    assert_eq!(is_list_word("9999)"), true);
    assert_eq!(is_list_word("9999)."), false);
  }

  #[test]
  fn it_should_find_text_that_starts_a_block_at_a_line_start() {
    assert_eq!(starts_block_at_line_start("test", "test", true), false);
    assert_eq!(wrapping_word_starts_block("-", "-", true), true);
    assert_eq!(wrapping_word_starts_block("1.", "1.", true), true);
    assert_eq!(starts_block_at_line_start(">", ">", true), true);
    assert_eq!(starts_block_at_line_start(">text", ">text", true), true);
    assert_eq!(starts_block_at_line_start("#", "#", true), true);
    assert_eq!(starts_block_at_line_start("######", "######", true), true);
    assert_eq!(starts_block_at_line_start("#######", "#######", true), false);
    assert_eq!(starts_block_at_line_start("#text", "#text", true), false);
    assert_eq!(starts_block_at_line_start("=", "=", true), true);
    assert_eq!(starts_block_at_line_start("===", "===", true), true);
    assert_eq!(starts_block_at_line_start("=text", "=text", true), false);
    assert_eq!(starts_block_at_line_start("---", "---", true), true);
    assert_eq!(starts_block_at_line_start("***", "***", true), true);
    assert_eq!(starts_block_at_line_start("___", "___", true), true);
    assert_eq!(starts_block_at_line_start("~~~", "~~~", true), true);
    assert_eq!(starts_block_at_line_start("```", "```", true), true);
    assert_eq!(starts_block_at_line_start("~~", "~~", true), false);
    assert_eq!(starts_block_at_line_start("---a", "---a", true), false);
    // two dashes underline the line above into a heading
    assert_eq!(starts_block_at_line_start("--", "--", true), true);
    // html, a footnote definition, and a table's delimiter row
    assert_eq!(starts_block_at_line_start("<div>", "<div>", true), true);
    assert_eq!(starts_block_at_line_start("<!-- x -->", "<!-- x -->", true), true);
    assert_eq!(starts_block_at_line_start("[^note]:", "[^note]:", true), true);
    assert_eq!(starts_block_at_line_start("|---|", "|---|", true), true);
    // the word decides it even where the rest of the line reads as text, since
    // that text can wrap onto the line below and leave the word alone
    assert_eq!(starts_block_at_line_start("-- text", "-- text", true), true);
    assert_eq!(starts_block_at_line_start("--- text", "--- text", true), true);
    assert_eq!(starts_block_at_line_start("text --", "text --", true), false);
    // a list marker is only a marker once text follows it on the line, so it
    // counts for a word that wrapping would move but not for a node that
    // already begins a line
    assert_eq!(starts_block_at_line_start("40.", "40.", true), false);
    assert_eq!(wrapping_word_starts_block("40.", "40.", true), true);
    assert_eq!(starts_block_at_line_start("6. Test", "6. Test", true), false);
    assert_eq!(wrapping_word_starts_block("6. Test", "6. Test", true), true);
    // where the text after the word can't be wrapped away the word is never
    // left alone, so only what the whole line starts counts
    assert_eq!(starts_block_at_line_start("-- text", "-- text", false), false);
    assert_eq!(starts_block_at_line_start("--", "--", false), true);
    assert_eq!(
      starts_block_at_line_start("=== not a heading", "=== not a heading", false),
      false
    );
  }

  #[test]
  fn should_find_where_a_sentence_ends() {
    assert!(ends_sentence("This is a sentence."));
    assert!(ends_sentence("Is it?"));
    assert!(ends_sentence("It is!"));
    assert!(ends_sentence("It ended..."));
    // the space up to the next word is written before the check runs
    assert!(ends_sentence("This is a sentence.  "));
    // the markup and the marks that close a phrase are written after the
    // terminator
    assert!(ends_sentence("It was **bold.**"));
    assert!(ends_sentence(r#"He said "hi.""#));
    assert!(ends_sentence("(An aside.)"));
    // an abbreviation, which is written mid-sentence
    assert!(!ends_sentence("See e.g."));
    assert!(!ends_sentence("It is in the U.S."));
    assert!(!ends_sentence("Ask Dr."));
    assert!(!ends_sentence("Foo, bar, etc."));
    assert!(!ends_sentence("Written by J."));
    // a marker rather than the end of anything
    assert!(!ends_sentence("Step 1."));
    // a period is only the end of a sentence at the end of a word
    assert!(!ends_sentence("The file is foo.md"));
    assert!(!ends_sentence("No terminator here"));
    assert!(!ends_sentence(""));
    // the terminator on its own, which is what a sentence that ends in a link
    // leaves behind
    assert!(ends_sentence("."));
    // the halfwidth full stop, which ends a sentence like the full width one
    assert!(ends_sentence("あ｡"));
    // a domain or a file name is a word like any other, however many periods
    // are written within it
    assert!(ends_sentence("Visit example.com."));
    assert!(ends_sentence("The file is foo.md."));
    // ...but the parts of an abbreviation are short
    assert!(!ends_sentence("It happened at 5 p.m."));
    assert!(!ends_sentence("It is version 1.2."));
    // an abbreviation is read as it is written, so the ordinary word a shorter
    // one spells still ends a sentence
    assert!(ends_sentence("The answer is no."));
    assert!(!ends_sentence("See No."));
    assert!(ends_sentence("I ate the figs."));
    assert!(!ends_sentence("See Figs."));
    // an escaped period is read as the period it writes
    assert!(!ends_sentence("Step 2\\."));
    // the word begins after a script written without spaces between its words,
    // whose characters the line may be broken between, so however much of one
    // is drawn up in front of the word it reads the same
    assert!(!ends_sentence("あe.g."));
    assert!(!ends_sentence("ああe.g."));
    assert!(ends_sentence("これは。Rust."));
    // ...and a character of that script ending the text is the word, since
    // that is what a sentence of it ends with
    assert!(ends_sentence("あ。"));
    assert!(!ends_sentence("あ"));
    // however the letter and its marks are written
    assert!(!ends_sentence("It was É."));
    assert!(!ends_sentence("It was É."));
  }

  #[test]
  fn should_find_what_could_begin_a_sentence() {
    assert!(starts_sentence("This"));
    assert!(starts_sentence("Then more text."));
    assert!(starts_sentence("42 is the answer."));
    // the markup and the marks that open a phrase are written before the word
    assert!(starts_sentence("**Bold** text."));
    assert!(starts_sentence("[A link](https://example.com/)"));
    assert!(starts_sentence("これは"));
    // a word written in lowercase carries on the sentence before it
    assert!(!starts_sentence("then more text."));
    assert!(!starts_sentence("**bold** text."));
    assert!(!starts_sentence(""));
    // a mark that closes or trails a phrase can't open one
    assert!(!starts_sentence("」です"));
    assert!(!starts_sentence("、==="));
    assert!(!starts_sentence(")x"));
    // ...but a mark that opens one is written before the word it opens
    assert!(starts_sentence("「こんにちは"));
  }

  #[test]
  fn should_unindent() {
    assert_eq!(unindent("  1\r\n  2"), "1\r\n2");
    assert_eq!(unindent("  1\n 2"), " 1\n2");
    assert_eq!(unindent(" 1\n  2"), "1\n 2");
    assert_eq!(unindent("1\n2"), "1\n2");
    // a character that only looks like a space is text of the code rather than
    // the indentation written before it
    assert_eq!(unindent("\u{3000}1\n\u{3000}\u{3000}2"), "\u{3000}1\n\u{3000}\u{3000}2");
    assert_eq!(unindent("  \u{3000}1\n  \u{3000}2"), "\u{3000}1\n\u{3000}2");
  }

  #[test]
  fn it_should_only_rule_out_words_that_cant_start_a_block() {
    // every ascii character the first character check rules out has to be one
    // that the checks after it would have found nothing for either
    let suffixes = [
      "", " a", ".", ". a", ") a", "a", "  ", "\n", "]: a", "^a]: a", "-|-", "---",
    ];
    for byte in (0..128u8).filter(|b| !can_begin_block_word(*b)) {
      for suffix in suffixes {
        for repeat in 1..=3 {
          let text = format!("{}{}", (byte as char).to_string().repeat(repeat), suffix);
          for word_can_be_left_alone in [true, false] {
            assert!(
              !is_list_word(leading_word(&text)) && !starts_block_at_line_start(&text, &text, word_can_be_left_alone),
              "{text:?} starts a block"
            );
          }
        }
      }
    }
  }
}
