use std::collections::HashMap;

use dprint_core::configuration::*;
use dprint_core::generate_str_to_from;
use serde::Deserialize;
use serde::Serialize;

/// Resolved markdown configuration.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Configuration {
  pub line_width: u32,
  pub new_line_kind: NewLineKind,
  pub text_wrap: TextWrap,
  /// How to break a line within a script written without spaces between its
  /// words, such as Chinese or Japanese, when wrapping text. Off (`Never`) by
  /// default, since Chromium and WebKit render such a break as a space, unlike
  /// Firefox, so a break the formatter wrote would show up in the rendered text
  /// for most readers.
  pub wrap_unspaced_scripts: WrapUnspacedScripts,
  /// Whether to break a line within a code span when wrapping text. On by
  /// default. When off, a code span is left on one line, however long it runs,
  /// so that the command or path it holds reads whole in the source, where it
  /// is searched for and copied out of, and the text around it is broken
  /// before or after it instead. A line break written within a span is still
  /// kept where `text_wrap` keeps line breaks.
  pub wrap_code_spans: bool,
  pub emphasis_kind: EmphasisKind,
  pub strong_kind: StrongKind,
  pub hard_break_kind: HardBreakKind,
  /// The maximum number of consecutive blank lines to keep between blocks.
  pub max_blank_lines: u32,
  #[serde(rename = "heading.kind")]
  pub heading_kind: HeadingKind,
  /// The number of blank lines to write above a heading. That many are written
  /// even where `max_blank_lines` is lower, though a heading drawn up against
  /// the block above it within a list is left there, which keeps the list
  /// tight. `None` keeps the blank lines that were written, the same as any
  /// other block.
  #[serde(rename = "heading.blankLinesAbove")]
  pub heading_blank_lines_above: Option<u32>,
  /// The character to write thematic breaks with.
  #[serde(rename = "thematicBreak.kind")]
  pub thematic_break_kind: ThematicBreakKind,
  /// The character to write the marker of an unordered list's items with.
  #[serde(rename = "list.unorderedMarker")]
  pub list_unordered_marker: ListUnorderedMarker,
  #[serde(rename = "list.indentKind")]
  pub list_indent_kind: ListIndentKind,
  /// How to number the items of an ordered list.
  #[serde(rename = "list.orderedNumbering")]
  pub list_ordered_numbering: ListOrderedNumbering,
  #[serde(rename = "codeBlock.skipFormat")]
  pub code_block_skip_format: bool,
  /// Whether to fail the file when the plugin that formats the code within a
  /// code block reports an error, which is what it does when the code doesn't
  /// parse, rather than leaving that code as it was written.
  #[serde(rename = "codeBlock.raiseSyntaxErrors")]
  pub code_block_raise_syntax_errors: bool,
  #[serde(rename = "codeBlock.preserveIndentation")]
  pub code_block_preserve_indentation: bool,
  #[serde(rename = "codeBlock.preserveBlankLines")]
  pub code_block_preserve_blank_lines: bool,
  /// The character to write the fences of a fenced code block with.
  #[serde(rename = "codeBlock.fence")]
  pub code_block_fence: CodeBlockFence,
  /// Whether to override the `useTabs` configuration of the plugin that
  /// formats the code within a code block. `None` leaves it to that plugin.
  #[serde(rename = "codeBlock.useTabs")]
  pub code_block_use_tabs: Option<bool>,
  /// Whether to override the `indentWidth` configuration of the plugin that
  /// formats the code within a code block. `None` leaves it to that plugin.
  #[serde(rename = "codeBlock.indentWidth")]
  pub code_block_indent_width: Option<u8>,
  /// Whether to leave the html written within the file as it was rather than
  /// laying out its tags and their content.
  #[serde(rename = "html.skipFormat")]
  pub html_skip_format: bool,
  /// Whether to indent the html written within the file with tabs.
  #[serde(rename = "html.useTabs")]
  pub html_use_tabs: bool,
  /// The number of spaces to indent the html written within the file with.
  #[serde(rename = "html.indentWidth")]
  pub html_indent_width: u8,
  /// Whether to write a space before the `/>` that closes a self-closing tag,
  /// so that a tag is written as `<br />` rather than as `<br/>`.
  #[serde(rename = "html.selfClosingSpace")]
  pub html_self_closing_space: bool,
  /// Whether to write an element's content, or a tag's attributes, on the one
  /// line when they fit even where they were written across lines. Off by
  /// default, so that content and attributes written across lines are kept
  /// that way and only reindented.
  #[serde(rename = "html.preferSingleLine")]
  pub html_prefer_single_line: bool,
  /// Whether to leave a table's rows as they were written rather than
  /// aligning their cells into columns.
  #[serde(rename = "table.skipFormat")]
  pub table_skip_format: bool,
  /// The padding to write around the text of a table's cells. Has no effect on
  /// a table left as it was written by `table.skipFormat`.
  #[serde(rename = "table.cellPadding")]
  pub table_cell_padding: TableCellPadding,
  /// The least number of characters to write a table's column out to, which
  /// counts the colons of its delimiter. A column is never narrower than its
  /// delimiter needs, which is a dash and any colons. Only has an effect when
  /// `table.cellPadding` is `align`, since no other padding writes a column
  /// out to a width.
  #[serde(rename = "table.minColumnWidth")]
  pub table_min_column_width: u8,
  /// Whether to leave the yaml front matter at the top of the file as it was
  /// written rather than formatting it with the plugin that handles yaml.
  #[serde(rename = "frontMatter.skipFormat")]
  pub front_matter_skip_format: bool,
  /// Whether to read the blocks of Python-Markdown's extensions that hold
  /// content indented beneath a header line: admonitions (ex. `!!! note`),
  /// collapsible blocks (ex. `??? note`) and content tabs (ex. `=== "Tab"`).
  #[serde(rename = "pythonMarkdown.blocks")]
  pub python_markdown_blocks: bool,
  pub ignore_directive: String,
  pub ignore_file_directive: String,
  pub ignore_start_directive: String,
  pub ignore_end_directive: String,
  /// Custom tag to file extension mappings for formatting code blocks.
  /// For example: { "custom-tag": "md" }
  #[serde(default)]
  pub tags: HashMap<String, String>,
}

/// Text wrapping possibilities.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TextWrap {
  /// Always wraps text.
  Always,
  /// Maintains line breaks (default).
  Maintain,
  /// Maintains line breaks, but wraps a line that runs past the line width.
  ///
  /// This is `Maintain` with the wrapping of `Always` layered on top: no line
  /// is ever drawn up into the one above it, so the breaks that were written
  /// stay where they are, while a line too long to fit is broken up.
  MaintainAndWrap,
  /// Never wraps text.
  Never,
  /// Writes one sentence per line, ignoring the line width.
  ///
  /// This is the part of [semantic line breaks](https://sembr.org/) that can be
  /// applied without knowing what the text means: a line break is written where
  /// a sentence ends and nowhere else, which keeps a diff to the sentences that
  /// were edited.
  Sentence,
}

impl TextWrap {
  /// Whether the line breaks the file was written with are kept where they
  /// are, rather than the text being written back out over the lines it fits
  /// on.
  pub(crate) fn keeps_line_breaks(&self) -> bool {
    matches!(self, TextWrap::Maintain | TextWrap::MaintainAndWrap)
  }
}

generate_str_to_from![
  TextWrap,
  [Always, "always"],
  [Maintain, "maintain"],
  [MaintainAndWrap, "maintainAndWrap"],
  [Never, "never"],
  [Sentence, "sentence"]
];

/// How to wrap a script written without spaces between its words, such as
/// Chinese or Japanese.
#[derive(Clone, PartialEq, Eq, Copy, Debug, Default)]
pub enum WrapUnspacedScripts {
  /// Leaves a run of an unspaced script on one line, however long it runs, and
  /// keeps any line break written within one where it was (default).
  #[default]
  Never,
  /// Breaks only after fullwidth/halfwidth CJK clause punctuation and closing
  /// brackets or quotes, avoiding mid-word breaks.
  Punctuation,
  /// Breaks between any characters of an unspaced script where line-breaking
  /// rules permit.
  Always,
}

impl WrapUnspacedScripts {
  /// Whether unspaced script wrapping is enabled (`Punctuation` or `Always`).
  pub(crate) fn is_enabled(self) -> bool {
    self != Self::Never
  }
}

impl From<bool> for WrapUnspacedScripts {
  fn from(value: bool) -> Self {
    if value {
      Self::Always
    } else {
      Self::Never
    }
  }
}

impl Serialize for WrapUnspacedScripts {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    match self {
      Self::Never => serializer.serialize_bool(false),
      Self::Punctuation => serializer.serialize_str("punctuation"),
      Self::Always => serializer.serialize_bool(true),
    }
  }
}

impl<'de> Deserialize<'de> for WrapUnspacedScripts {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    struct WrapUnspacedScriptsVisitor;

    impl serde::de::Visitor<'_> for WrapUnspacedScriptsVisitor {
      type Value = WrapUnspacedScripts;

      fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a boolean or \"never\", \"punctuation\", or \"always\"")
      }

      fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E>
      where
        E: serde::de::Error,
      {
        Ok(value.into())
      }

      fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
      where
        E: serde::de::Error,
      {
        value.parse().map_err(E::custom)
      }
    }

    deserializer.deserialize_any(WrapUnspacedScriptsVisitor)
  }
}

generate_str_to_from![
  WrapUnspacedScripts,
  [Never, "never"],
  [Punctuation, "punctuation"],
  [Always, "always"]
];

/// The character to use for emphasis/italics.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EmphasisKind {
  /// Uses asterisks (*) for emphasis.
  Asterisks,
  /// Uses underscores (_) for emphasis (default).
  Underscores,
}

generate_str_to_from![EmphasisKind, [Asterisks, "asterisks"], [Underscores, "underscores"]];

/// The character to use for strong emphasis/bold.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StrongKind {
  /// Uses asterisks (**) for strong emphasis (default).
  Asterisks,
  /// Uses underscores (__) for strong emphasis.
  Underscores,
}

generate_str_to_from![StrongKind, [Asterisks, "asterisks"], [Underscores, "underscores"]];

/// The style of heading to use for level 1 and level 2 headings:
/// [setext](https://spec.commonmark.org/0.31.2/#setext-headings) or
/// [ATX](https://spec.commonmark.org/0.31.2/#atx-headings). Level 3 and
/// higher headings always use ATX headings, since Markdown only supports
/// setext headers for levels 1 and 2.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HeadingKind {
  /// Uses an underline of `=` or `-` beneath the heading text for level 1 and
  /// 2 headings.
  Setext,
  /// Uses `#` or `##` before the heading text for level 1 and 2 headings.
  Atx,
}

generate_str_to_from![HeadingKind, [Setext, "setext"], [Atx, "atx"]];

/// The character to write a [thematic break](https://spec.commonmark.org/0.31.2/#thematic-breaks)
/// with.
///
/// Where the chosen character would change what the break is read as, the
/// other one of dashes and asterisks is written instead: dashes beneath a
/// paragraph underline it into a heading, and a break of the same character
/// as the list marker beside it reads as one longer break.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThematicBreakKind {
  /// Writes `---` (default).
  Dashes,
  /// Writes `***`.
  Asterisks,
  /// Writes `___`.
  Underscores,
}

generate_str_to_from![
  ThematicBreakKind,
  [Dashes, "dashes"],
  [Asterisks, "asterisks"],
  [Underscores, "underscores"]
];

/// The style of [hard line break](https://spec.commonmark.org/0.31.2/#hard-line-breaks)
/// to use.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HardBreakKind {
  /// Uses a trailing backslash (default).
  Backslash,
  /// Uses two trailing spaces.
  ///
  /// Note that some tools strip trailing whitespace, which would
  /// silently remove these hard line breaks.
  DoubleSpace,
}

generate_str_to_from![HardBreakKind, [Backslash, "backslash"], [DoubleSpace, "doubleSpace"]];

/// The padding to write around the text of a table's cells.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TableCellPadding {
  /// Pads a cell out to the width of its column, which aligns the cells of a
  /// column with each other (default).
  ///
  /// The width of one cell then decides how every row of the table is written,
  /// so editing a single cell can rewrite all of them.
  Align,
  /// Writes a single space on either side of a cell's text.
  Space,
  /// Writes no space around a cell's text.
  None,
}

generate_str_to_from![TableCellPadding, [Align, "align"], [Space, "space"], [None, "none"]];

/// The character to use primarily for lists.
///
/// Unnumbered lists will be formatted to use a common list character, i.e., the primary list
/// character. Additionally, an alternate list character is used to separate lists which are not
/// separated by other paragraphs. This parameter defines which character should be used as primary
/// list character, i.e., either '-' (default) or '*'. The alternate list character will be the one
/// which is _not_ primary.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ListUnorderedMarker {
  /// Uses dashes (-) as primary character for lists (default).
  ///
  /// In this case, asterisks are used as alternate list characters.
  Dashes,
  /// Uses asterisks (*) as primary character for lists.
  ///
  /// In this case, dashes are used as alternate list characters.
  Asterisks,
}

impl ListUnorderedMarker {
  /// Determine the character to use for a list, i.e., '-' or '*'.
  ///
  /// The result depends on the configuration and whether the primary or alternate character is
  /// requested. See [`Self`].
  pub fn list_char(&self, is_alternate: bool) -> char {
    match (self, is_alternate) {
      (Self::Dashes, true) | (Self::Asterisks, false) => '*',
      _ => '-',
    }
  }
}

generate_str_to_from![ListUnorderedMarker, [Dashes, "dashes"], [Asterisks, "asterisks"]];

/// The style of indentation to use for list items.
///
/// CommonMark aligns continuation lines to the content column after the marker
/// (e.g. 3 spaces for `1. `, 4 spaces for `10. `). PythonMarkdown uses a fixed
/// 4-space indent regardless of marker width, which is required by tools like
/// mkdocs-material.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ListIndentKind {
  /// Indents continuation lines to align with the content after the list marker (default).
  CommonMark,
  /// Always indents by 4 spaces, regardless of marker width.
  PythonMarkdown,
}

generate_str_to_from![
  ListIndentKind,
  [CommonMark, "commonMark"],
  [PythonMarkdown, "pythonMarkdown"]
];

/// How to number the items of an ordered list.
///
/// Only the number of a list's first item changes how it renders, so the
/// numbers of the items after it are free to be counted up or repeated.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ListOrderedNumbering {
  /// Counts up from the list's first number, unless the list's first two
  /// items are both written as `1`, in which case every item is (default).
  Auto,
  /// Counts up from the list's first number (ex. `1.`, `2.`, `3.`).
  Ascending,
  /// Writes every item with the list's first number (ex. `1.`, `1.`, `1.`).
  Same,
}

generate_str_to_from![
  ListOrderedNumbering,
  [Auto, "auto"],
  [Ascending, "ascending"],
  [Same, "same"]
];

/// The character to write the fences of a [fenced code block](https://spec.commonmark.org/0.31.2/#fenced-code-blocks)
/// with.
///
/// A code block whose info string holds a backtick is always fenced with
/// tildes, since a backtick fence's info string can't hold one.
#[derive(Clone, PartialEq, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CodeBlockFence {
  /// Fences code blocks with backticks (ex. ```` ``` ````) (default).
  Backticks,
  /// Fences code blocks with tildes (ex. `~~~`).
  Tildes,
}

generate_str_to_from![CodeBlockFence, [Backticks, "backticks"], [Tildes, "tildes"]];
