use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use dprint_core::configuration::resolve_new_line_kind;
use dprint_core::formatting::*;
use dprint_core::plugins::is_same_text;

use super::configuration::Configuration;
use super::generation::count_new_lines;
use super::generation::generate;
use super::generation::is_ignore_comment;
use super::generation::strip_metadata_header;
use super::generation::Context;

/// Error that can occur while formatting markdown text.
#[derive(Debug, thiserror::Error)]
pub enum FormatError {
  /// The text could not be parsed as markdown.
  ///
  /// Whatever the parser can't make sense of is read as the paragraphs it
  /// renders as, so this is only for a document written in a way the parser
  /// won't follow at all -- blocks nested more deeply than it will go.
  #[error("{0}")]
  Parse(String),
  /// An error occurred while formatting the text of a code block.
  #[error("{0}")]
  CodeBlock(Box<dyn std::error::Error + Send + Sync + 'static>),
}

impl FormatError {
  /// Says which line of the file the code block that failed to format was
  /// written on.
  fn in_code_block_on_line(self, line: u32) -> FormatError {
    FormatError::CodeBlock(Box::new(CodeBlockErrorOnLine { line, error: self }))
  }
}

impl From<std::string::FromUtf8Error> for FormatError {
  fn from(err: std::string::FromUtf8Error) -> Self {
    FormatError::CodeBlock(err.into())
  }
}

/// Formats a file.
///
/// Returns the formatted text, or `None` when it's the same as what was given.
///
/// The arena the file is formatted in is taken from `arena_pool`, which keeps
/// its memory for the next format. Reuse the same pool between files, since
/// that's faster than allocating the memory again each time.
pub fn format_text(
  file_text: &str,
  config: &Configuration,
  arena_pool: &ArenaPool,
  format_code_block_text: impl for<'a> FnMut(&str, &'a str, u32) -> Result<Option<String>, FormatError>,
) -> Result<Option<String>, FormatError> {
  let result = format_text_inner(file_text, config, None, arena_pool, format_code_block_text)?;

  match result {
    Some(result) if is_same_text(&result, file_text) => Ok(None),
    Some(result) => Ok(Some(result)),
    None => Ok(None),
  }
}

/// Formats a file, only formatting the code blocks within `code_block_range`
/// when there is one.
pub(crate) fn format_text_inner(
  file_text: &str,
  config: &Configuration,
  code_block_range: Option<Range<usize>>,
  arena_pool: &ArenaPool,
  format_code_block_text: impl for<'a> FnMut(&str, &'a str, u32) -> Result<Option<String>, FormatError>,
) -> Result<Option<String>, FormatError> {
  let full_text = file_text;
  let file_text = strip_bom(file_text);
  // the lines taken off the front of the file, which the lines the rest of it
  // is reported on are still counted from
  let stripped_lines = count_new_lines(&full_text[..full_text.len() - file_text.len()]);

  // a code block whose plugin errors can't fail the file from where it's
  // generated, so the error is carried out of the generation and raised here
  let code_block_error = Rc::new(RefCell::new(None));
  let text = {
    let arena = arena_pool.create_arena();
    let (source_file, markdown_text) = match parse_source_file(file_text, config, arena.bump())? {
      ParseFileResult::IgnoreFile => return Ok(None),
      ParseFileResult::SourceFile(file) => file,
    };
    let mut context = Context::new(
      &arena,
      arena_pool,
      markdown_text,
      config,
      (source_file.link_labels, source_file.footnote_labels),
      format_code_block_text,
      code_block_error.clone(),
    );
    context.code_block_range = code_block_range;
    let print_items = generate(&source_file.into(), &mut context);
    dprint_core::formatting::print(print_items, config_to_print_options(file_text, config))
  };

  let code_block_error = code_block_error.borrow_mut().take();
  match code_block_error {
    Some(code_block_error) => {
      let line = stripped_lines + count_new_lines(&file_text[..code_block_error.pos]) + 1;
      Err(code_block_error.error.in_code_block_on_line(line))
    }
    None => Ok(Some(text)),
  }
}

#[cfg(feature = "tracing")]
pub fn trace_file(
  file_text: &str,
  config: &Configuration,
  format_code_block_text: impl for<'a> FnMut(&str, &'a str, u32) -> Result<Option<String>, FormatError>,
) -> dprint_core::formatting::TracingResult {
  let arena_pool = ArenaPool::new();
  let arena = arena_pool.create_arena();
  let (source_file, markdown_text) = match parse_source_file(file_text, config, arena.bump()).unwrap() {
    ParseFileResult::IgnoreFile => panic!("Cannot trace file because it has an ignore file comment."),
    ParseFileResult::SourceFile(file) => file,
  };
  let mut context = Context::new(
    &arena,
    &arena_pool,
    markdown_text,
    config,
    (source_file.link_labels, source_file.footnote_labels),
    format_code_block_text,
    Default::default(),
  );
  let print_items = generate(&source_file.into(), &mut context);
  dprint_core::formatting::trace_printing(print_items, config_to_print_options(file_text, config))
}

/// Removes the byte order marks a file begins with, along with any whitespace
/// written before them.
///
/// More than one is removed, and the whitespace with them, because taking off
/// only the first would leave another at the start of the file once the
/// whitespace around it was written out -- for the next run to take off in
/// turn. Text that begins with no mark at all is left as it is.
pub(crate) fn strip_bom(text: &str) -> &str {
  let mut rest = text;
  loop {
    let trimmed = rest.trim_start_matches([' ', '\t', '\n', '\r']);
    match trimmed.strip_prefix('\u{FEFF}') {
      Some(after) => rest = after,
      None => return rest,
    }
  }
}

enum ParseFileResult<'a> {
  IgnoreFile,
  SourceFile((crate::generation::common::SourceFile<'a>, &'a str)),
}

fn parse_source_file<'a>(
  file_text: &'a str,
  config: &Configuration,
  bump: &'a bumpalo::Bump,
) -> Result<ParseFileResult<'a>, FormatError> {
  // check for the presence of a dprint-ignore-file comment before parsing
  if is_ignore_comment(strip_metadata_header(file_text), &config.ignore_file_directive) {
    return Ok(ParseFileResult::IgnoreFile);
  }

  let file =
    crate::parser::parse(file_text, bump, parse_options(config)).map_err(|err| FormatError::Parse(err.to_string()))?;
  Ok(ParseFileResult::SourceFile((file, file_text)))
}

/// An error a code block's plugin ran into, along with where in the file the
/// code block was written.
#[derive(Debug, thiserror::Error)]
#[error("the code block on line {line} failed to format\n\n{error}")]
struct CodeBlockErrorOnLine {
  /// The line the code block starts on, counting from one.
  line: u32,
  error: FormatError,
}

/// The syntax to read the file with beyond what's always read.
pub(crate) fn parse_options(config: &Configuration) -> crate::parser::ParseOptions {
  crate::parser::ParseOptions {
    python_markdown_blocks: config.python_markdown_blocks,
  }
}

fn config_to_print_options(file_text: &str, config: &Configuration) -> PrintOptions {
  PrintOptions {
    indent_width: 1, // force
    max_width: config.line_width,
    use_tabs: false, // ignore tabs, always use spaces
    new_line_text: resolve_new_line_kind(file_text, config.new_line_kind),
    // the formatted text is usually about as long as the original
    output_capacity: file_text.len() + file_text.len() / 16,
  }
}

#[cfg(test)]
mod test {
  use super::*;
  use crate::configuration::ConfigurationBuilder;
  use crate::configuration::TextWrap;
  use crate::configuration::WrapUnspacedScripts;

  #[test]
  fn strips_bom() {
    for input_text in [
      "\u{FEFF}#  Title",
      "\u{FEFF}# Title\n",
      "\u{FEFF}\u{FEFF}# Title\n",
      "  \u{FEFF}# Title\n",
      "\u{FEFF}\n\u{FEFF}# Title\n",
    ] {
      let config = ConfigurationBuilder::new().build();
      let result = format_text(input_text, &config, &ArenaPool::new(), |_, _, _| Ok(None)).unwrap();
      assert_eq!(result, Some("# Title\n".to_string()));
    }
  }

  #[test]
  fn reports_the_line_the_code_block_starts_on() {
    for (file_text, line) in [
      ("# Title\n\n```error\nnot  code\n```\n", 3),
      ("# Title\r\n\r\n```error\r\nnot  code\r\n```\r\n", 3),
      ("---\na: b\n---\n\n# Title\n\n```error\nnot  code\n```\n", 7),
      // the lines taken off with the byte order marks still count
      ("\n\n\u{FEFF}# Title\n\n```error\nnot  code\n```\n", 5),
    ] {
      let error = format_failing_code_block(file_text, &raise_errors_config())
        .err()
        .unwrap();
      assert_eq!(
        error.to_string(),
        format!("the code block on line {} failed to format\n\nsyntax error", line)
      );
    }
  }

  #[test]
  fn leaves_code_block_as_written_when_not_enabled() {
    let config = ConfigurationBuilder::new().build();
    let result = format_failing_code_block("#  Title\n\n```error\nnot  code\n```\n", &config).unwrap();
    assert_eq!(result, Some("# Title\n\n```error\nnot  code\n```\n".to_string()));
  }

  #[test]
  fn does_not_error_when_code_blocks_are_not_formatted() {
    let config = ConfigurationBuilder::new()
      .code_block_raise_syntax_errors(true)
      .code_block_skip_format(true)
      .build();
    let result = format_failing_code_block("# Title\n\n```error\nnot  code\n```\n", &config).unwrap();
    assert_eq!(result, None);
  }

  #[test]
  fn does_not_error_on_ignored_code_block() {
    let file_text = "<!-- dprint-ignore -->\n\n```error\nnot  code\n```\n";
    let result = format_failing_code_block(file_text, &raise_errors_config()).unwrap();
    assert_eq!(result, None);
  }

  #[test]
  fn errors_on_code_block_within_a_markdown_code_block() {
    let file_text = r#"````md
# Title

```error
not  code
```
````
"#;
    let error = format_failing_code_block(file_text, &raise_errors_config())
      .err()
      .unwrap();
    // the line the inner error reports is the line of the markdown the code
    // block holds, rather than a line of the file it's written in
    assert_eq!(
      error.to_string(),
      concat!(
        "the code block on line 1 failed to format\n\n",
        "the code block on line 3 failed to format\n\nsyntax error"
      )
    );
  }

  #[test]
  fn empty_and_whitespace_only_files() {
    let config = ConfigurationBuilder::new().build();
    assert_eq!(
      format_text("", &config, &ArenaPool::new(), |_, _, _| Ok(None)).unwrap(),
      None
    );
    for input_text in ["\n", "\n\n\n", "   \n  \n", "\u{FEFF}", "\u{FEFF}\n"] {
      let result = format_text(input_text, &config, &ArenaPool::new(), |_, _, _| Ok(None)).unwrap();
      assert_eq!(result, Some(String::new()), "{:?}", input_text);
    }
  }

  #[test]
  fn ends_the_file_with_a_single_newline() {
    let config = ConfigurationBuilder::new().build();
    for (input_text, expected) in [("a", Some("a\n")), ("a\n", None), ("a\n\n", Some("a\n"))] {
      let result = format_text(input_text, &config, &ArenaPool::new(), |_, _, _| Ok(None)).unwrap();
      assert_eq!(result.as_deref(), expected, "{:?}", input_text);
    }
  }

  #[test]
  fn new_line_kind() {
    let config = ConfigurationBuilder::new().build();
    let result = format_text("a\r\nb\r\n", &config, &ArenaPool::new(), |_, _, _| Ok(None)).unwrap();
    assert_eq!(result.as_deref(), Some("a\nb\n"));

    let config = ConfigurationBuilder::new()
      .new_line_kind(dprint_core::configuration::NewLineKind::Auto)
      .build();
    for (input_text, expected) in [
      ("a\r\nb\r\n", None),
      ("a\nb\r\n", Some("a\r\nb\r\n")),
      ("a\r\nb", Some("a\r\nb\r\n")),
      ("\u{FEFF}a\r\nb\r\n", Some("a\r\nb\r\n")),
    ] {
      let result = format_text(input_text, &config, &ArenaPool::new(), |_, _, _| Ok(None)).unwrap();
      assert_eq!(result.as_deref(), expected, "{:?}", input_text);
    }
  }

  #[test]
  fn ignore_file_directive_variants() {
    let config = ConfigurationBuilder::new().build();
    for input_text in [
      "<!-- dprint-ignore-file -->\n#  a",
      "\u{FEFF}<!-- dprint-ignore-file -->\n#  a",
      "<!-- dprint-ignore-file -->\r\n#  a",
      "---\na: b\n---\n\n<!-- dprint-ignore-file -->\n#  a",
    ] {
      let result = format_text(input_text, &config, &ArenaPool::new(), |_, _, _| Ok(None)).unwrap();
      assert_eq!(result, None, "{:?}", input_text);
    }
  }

  #[test]
  fn code_block_callback_return_values() {
    let config = ConfigurationBuilder::new().build();
    let input_text = "```js\nx\n```\n";
    for returned in ["formatted", "formatted\n", "formatted\r\n", "formatted\n\n"] {
      let result = format_text(input_text, &config, &ArenaPool::new(), |_, _, _| {
        Ok(Some(returned.to_string()))
      })
      .unwrap();
      assert_eq!(result.as_deref(), Some("```js\nformatted\n```\n"), "{:?}", returned);
    }
    for returned in ["", "\n"] {
      let result = format_text(input_text, &config, &ArenaPool::new(), |_, _, _| {
        Ok(Some(returned.to_string()))
      })
      .unwrap();
      assert_eq!(result.as_deref(), Some("```js\n```\n"), "{:?}", returned);
    }
    let result = format_text(input_text, &config, &ArenaPool::new(), |_, text, _| {
      Ok(Some(text.to_string()))
    })
    .unwrap();
    assert_eq!(result, None);
  }

  #[test]
  fn code_block_callback_receives_tag_text_and_width() {
    let config = ConfigurationBuilder::new().line_width(12).build();
    let mut calls = Vec::new();
    let input_text = "```rust,ignore\nx\n```\n\n```JS\r\ny\r\nz\r\n```\r\n\n> - ```ts\n>   w\n>   ```\n";
    format_text(input_text, &config, &ArenaPool::new(), |tag, text, width| {
      calls.push(format!("{} {:?} {}", tag, text, width));
      Ok(None)
    })
    .unwrap();
    // the tag is passed as written and the width is what is left after the
    // indentation, though never below 10
    assert_eq!(calls, vec!["rust \"x\" 12", "JS \"y\\nz\" 12", "ts \"w\" 10"]);
  }

  #[test]
  fn code_block_callback_not_called() {
    let mut calls = 0;
    let mut count = |_: &str, _: &str, _: u32| {
      calls += 1;
      Ok(None)
    };
    let config = ConfigurationBuilder::new().code_block_skip_format(true).build();
    assert_eq!(
      format_text("```js\nx\n```\n", &config, &ArenaPool::new(), &mut count).unwrap(),
      None
    );
    let config = ConfigurationBuilder::new().build();
    for input_text in [
      "<!-- dprint-ignore-start -->\n\n```js\nx\n```\n\n<!-- dprint-ignore-end -->\n",
      "```\nx\n```\n",
      "    x\n",
    ] {
      assert_eq!(
        format_text(input_text, &config, &ArenaPool::new(), &mut count).unwrap(),
        None,
        "{:?}",
        input_text
      );
    }
    assert_eq!(calls, 0);
  }

  #[test]
  fn front_matter_skip_format() {
    let input_text = "---\ntitle:   Some Title\n---\n\n# Title\n\n```yaml\na:   b\n```\n";
    let format_yaml = |tag: &str, text: &str, _: u32| {
      assert_eq!(tag, "yaml");
      Ok(Some(text.replace(":   ", ": ")))
    };

    let config = ConfigurationBuilder::new().build();
    let result = format_text(input_text, &config, &ArenaPool::new(), format_yaml).unwrap();
    assert_eq!(
      result.as_deref(),
      Some("---\ntitle: Some Title\n---\n\n# Title\n\n```yaml\na: b\n```\n")
    );

    // only the front matter is left as written, not yaml code blocks
    let config = ConfigurationBuilder::new().front_matter_skip_format(true).build();
    let result = format_text(input_text, &config, &ArenaPool::new(), format_yaml).unwrap();
    assert_eq!(
      result.as_deref(),
      Some("---\ntitle:   Some Title\n---\n\n# Title\n\n```yaml\na: b\n```\n")
    );
  }

  #[test]
  fn nested_markdown_forwards_inner_tags() {
    let config = ConfigurationBuilder::new().build();
    for outer_tag in ["markdown", "md", "MD", "Markdown"] {
      let input_text = format!("````{}\n#  Title\n\n```js\nx\n```\n````\n", outer_tag);
      let mut tags = Vec::new();
      let result = format_text(&input_text, &config, &ArenaPool::new(), |tag, _, _| {
        tags.push(tag.to_string());
        Ok(None)
      })
      .unwrap();
      assert_eq!(tags, vec!["js"], "{}", outer_tag);
      let expected = format!("````{}\n# Title\n\n```js\nx\n```\n````\n", outer_tag);
      assert_eq!(result.as_deref(), Some(expected.as_str()));
    }
  }

  #[test]
  fn preserve_options_pass_text_through() {
    let config = ConfigurationBuilder::new()
      .code_block_preserve_indentation(true)
      .build();
    let mut seen = Vec::new();
    format_text("```js\n    x\n```\n", &config, &ArenaPool::new(), |_, text, _| {
      seen.push(text.to_string());
      Ok(None)
    })
    .unwrap();
    assert_eq!(seen, vec!["    x"]);

    let config = ConfigurationBuilder::new()
      .code_block_preserve_blank_lines(true)
      .build();
    let mut seen = Vec::new();
    format_text("```js\n\nx\n\n```\n", &config, &ArenaPool::new(), |_, text, _| {
      seen.push(text.to_string());
      Ok(None)
    })
    .unwrap();
    assert_eq!(seen, vec!["\nx\n"]);
  }

  #[test]
  fn wrap_unspaced_scripts_punctuation_across_text_wrap_modes() {
    let cases = [
      (TextWrap::Always, 12, "人工\n智能，\n发展。\n", "人工智能，\n发展。\n"),
      (
        TextWrap::Maintain,
        12,
        "人工智能，发展。\n第二行\n内容。\n",
        "人工智能，发展。\n第二行\n内容。\n",
      ),
      (
        TextWrap::MaintainAndWrap,
        12,
        "人工智能，发展。\n短行。\n",
        "人工智能，\n发展。\n短行。\n",
      ),
      (TextWrap::Never, 12, "人工\n智能，\n发展。\n", "人工智能，发展。\n"),
      (
        TextWrap::Sentence,
        12,
        "人工\n智能，这是第一句。这是第二句。\n",
        "人工智能，这是第一句。\n这是第二句。\n",
      ),
    ];

    for (text_wrap, line_width, input, expected) in cases {
      let config = ConfigurationBuilder::new()
        .text_wrap(text_wrap)
        .line_width(line_width)
        .wrap_unspaced_scripts(WrapUnspacedScripts::Punctuation)
        .build();
      let pool = ArenaPool::new();
      let first_pass = format_text(input, &config, &pool, |_, _, _| Ok(None))
        .unwrap()
        .unwrap_or_else(|| input.to_string());
      assert_eq!(first_pass, expected, "first pass for {text_wrap:?}");

      let second_pass = format_text(&first_pass, &config, &pool, |_, _, _| Ok(None)).unwrap();
      assert_eq!(second_pass, None, "second pass should be idempotent for {text_wrap:?}");
    }
  }

  #[test]
  fn wrap_unspaced_scripts_always_preserves_existing_break_before_closing_punctuation() {
    let pool = ArenaPool::new();
    let input = "日本語\n。テスト\n";

    // Under `true` / `Always`, an existing dropped source newline remains a
    // `PossibleNewLine` unconditionally (matching pre-existing boolean behavior).
    for mode in [WrapUnspacedScripts::from(true), WrapUnspacedScripts::Always] {
      let config = ConfigurationBuilder::new()
        .text_wrap(TextWrap::Always)
        .line_width(6)
        .wrap_unspaced_scripts(mode)
        .build();
      let first_pass = format_text(input, &config, &pool, |_, _, _| Ok(None))
        .unwrap()
        .unwrap_or_else(|| input.to_string());
      assert_eq!(first_pass, "日本語\n。テス\nト\n", "first pass for {mode:?}");

      let second_pass = format_text(&first_pass, &config, &pool, |_, _, _| Ok(None)).unwrap();
      assert_eq!(second_pass, None, "second pass should be idempotent for {mode:?}");
    }

    // Under `Punctuation`, the pre-existing break before closing punctuation is
    // dropped and the line wraps after `。` instead.
    let punctuation_config = ConfigurationBuilder::new()
      .text_wrap(TextWrap::Always)
      .line_width(6)
      .wrap_unspaced_scripts(WrapUnspacedScripts::Punctuation)
      .build();
    let first_pass = format_text(input, &punctuation_config, &pool, |_, _, _| Ok(None))
      .unwrap()
      .unwrap_or_else(|| input.to_string());
    assert_eq!(first_pass, "日本語。\nテスト\n");

    let second_pass = format_text(&first_pass, &punctuation_config, &pool, |_, _, _| Ok(None)).unwrap();
    assert_eq!(second_pass, None);
  }

  #[test]
  fn wrap_unspaced_scripts_punctuation_idempotency_edge_cases() {
    let cases = [
      // Inline delimiters adjacent to clause punctuation and mid-word breaks
      (
        "emphasis after clause punctuation break normalizes asterisk to underscore",
        TextWrap::Always,
        20,
        "这是一段很长的中文，\n*强调文字*。\n",
        "这是一段很长的中文，\n_强调文字_。\n",
      ),
      (
        "emphasis rejoined after mid-word break keeps asterisk delimiter",
        TextWrap::Always,
        20,
        "这是一段很长的中文\n*强调文字*。\n",
        "这是一段很长的中文*强调文字*。\n",
      ),
      (
        "emphasis after clause break followed by mid-word break switches underscore to asterisk",
        TextWrap::Always,
        20,
        "这是一段很长的中文，\n_强调文字_\n下一句话。\n",
        "这是一段很长的中文，\n*强调文字*下一句话。\n",
      ),
      (
        "strong decoration ending with punctuation keeps space on join",
        TextWrap::Always,
        40,
        "这是一段中文，**强调文字，**\n下一句话。\n",
        "这是一段中文，**强调文字，** 下一句话。\n",
      ),
      // Nested inline nodes
      (
        "nested strong and emphasis wraps inside innermost text at punctuation",
        TextWrap::Always,
        20,
        "**这是很长的粗体句子，_里面还有斜体，继续写。_**\n",
        "**这是很长的粗体句子，_里面还有斜体，\n继续写。_**\n",
      ),
      (
        "inline link ending in clause punctuation keeps break point",
        TextWrap::Always,
        20,
        "[这是一段链接文字。](https://example.com)\n下一句也很长。\n",
        "[这是一段链接文字。](https://example.com)\n下一句也很长。\n",
      ),
      (
        "code span ending in clause punctuation keeps break point",
        TextWrap::Always,
        20,
        "`这是一段代码文字。`\n下一句也很长。\n",
        "`这是一段代码文字。`\n下一句也很长。\n",
      ),
      (
        "inline link after clause punctuation break stays wrapped while trailing text rejoins",
        TextWrap::Always,
        20,
        "这是一段很长的中文，\n[链接文字](https://example.com)\n下一句。\n",
        "这是一段很长的中文，\n[链接文字](https://example.com)下一句。\n",
      ),
      // Kinsoku boundaries (consecutive closing marks, opening brackets, small kana, prolonged sound, middle dot)
      (
        "consecutive closing marks stay attached and break only after outermost mark",
        TextWrap::Always,
        20,
        "これは長い説明です（詳しくはこちらを参照してください。）次の文章が続きます。\n",
        "これは長い説明です（詳しくはこちらを参照してください。）\n次の文章が続きます。\n",
      ),
      (
        "pre-existing break after opening bracket rejoins and wraps after closing punctuation",
        TextWrap::Always,
        16,
        "これは「\nテスト」です。次の文です。\n",
        "これは「テスト」\nです。\n次の文です。\n",
      ),
      (
        "kinsoku small kana, prolonged sound, and middle dot never start a line",
        TextWrap::Always,
        16,
        "テストです。っあー・次の文章を書きます。\n",
        "テストです。っあー・次の文章を書きます。\n",
      ),
      // U+3000 ideographic space boundaries
      (
        "clause punctuation followed by ideographic space U+3000 wraps cleanly and is idempotent",
        TextWrap::Always,
        20,
        "这是一段很长的中文，\u{3000}用来测试全角空格换行。\n",
        "这是一段很长的中文，\n\u{3000}用来测试全角空格换行。\n",
      ),
      (
        "pre-existing break after ideographic space U+3000 rejoins under Always",
        TextWrap::Always,
        20,
        "这是一段很长的中文\u{3000}\n用来测试全角空格换行。\n",
        "这是一段很长的中文\u{3000}用来测试全角空格换行。\n",
      ),
      // Block-start-sensitive text after clause punctuation (with and without space)
      (
        "block-start list marker after space stays off line start",
        TextWrap::Always,
        20,
        "这是一段很长的中文， - 列表项内容\n",
        "这是一段很长的中文， -\n列表项内容\n",
      ),
      (
        "block-start ordered list marker after space stays off line start",
        TextWrap::Always,
        20,
        "这是一段很长的中文， 1. 列表项内容\n",
        "这是一段很长的中文， 1.\n列表项内容\n",
      ),
      (
        "block-start blockquote marker after space stays off line start",
        TextWrap::Always,
        20,
        "这是一段很长的中文， > 引用内容\n",
        "这是一段很长的中文， >\n引用内容\n",
      ),
      (
        "block-start heading marker after space stays off line start",
        TextWrap::Always,
        20,
        "这是一段很长的中文， # 标题内容\n",
        "这是一段很长的中文， #\n标题内容\n",
      ),
      (
        "block-start thematic break after space stays off line start",
        TextWrap::Always,
        20,
        "这是一段很长的中文， ---\n",
        "这是一段很长的中文， ---\n",
      ),
      (
        "block-start markers directly after clause punctuation do not break into block starts",
        TextWrap::Always,
        20,
        "这是一段很长的中文，- 列表项内容\n\n这是一段很长的中文，1. 列表项内容\n\n这是一段很长的中文，# 标题内容\n",
        "这是一段很长的中文，-\n列表项内容\n\n这是一段很长的中文，1.\n列表项内容\n\n这是一段很长的中文，#\n标题内容\n",
      ),
      // MaintainAndWrap preserves existing breaks while wrapping nested inline text and U+3000 after punctuation
      (
        "maintainAndWrap wraps nested inline text and U+3000 while preserving manual breaks",
        TextWrap::MaintainAndWrap,
        20,
        "**这是很长的粗体句子，第二句在粗体里面。**\n这是一段很长的中文，\u{3000}第二句。\n手动\n换行。\n",
        "**这是很长的粗体句子，\n第二句在粗体里面。**\n这是一段很长的中文，\n\u{3000}第二句。\n手动\n换行。\n",
      ),
    ];

    let pool = ArenaPool::new();
    for (name, text_wrap, line_width, input, expected) in cases {
      let config = ConfigurationBuilder::new()
        .text_wrap(text_wrap)
        .line_width(line_width)
        .wrap_unspaced_scripts(WrapUnspacedScripts::Punctuation)
        .build();
      let first_pass = format_text(input, &config, &pool, |_, _, _| Ok(None))
        .unwrap()
        .unwrap_or_else(|| input.to_string());
      assert_eq!(first_pass, expected, "first pass failed for case: {name}");

      let second_pass = format_text(&first_pass, &config, &pool, |_, _, _| Ok(None)).unwrap();
      assert_eq!(second_pass, None, "second pass was not idempotent for case: {name}");
    }
  }

  /// A configuration that fails a file for an error a code block's plugin runs
  /// into.
  fn raise_errors_config() -> Configuration {
    ConfigurationBuilder::new().code_block_raise_syntax_errors(true).build()
  }

  /// Formats a file, with the plugin of any code block tagged `error` failing
  /// to format the code it holds.
  fn format_failing_code_block(file_text: &str, config: &Configuration) -> Result<Option<String>, FormatError> {
    format_text(file_text, config, &ArenaPool::new(), |tag, _, _| {
      if tag == "error" {
        Err(FormatError::CodeBlock("syntax error".into()))
      } else {
        Ok(None)
      }
    })
  }
}
