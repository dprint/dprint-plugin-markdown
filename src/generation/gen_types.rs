use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dprint_core::formatting::Arena;
use dprint_core::formatting::ArenaPool;
use dprint_core::formatting::PrintItemPath;
use dprint_core::formatting::PrintItems;
use dprint_core::formatting::Signal;

use super::utils::*;
use crate::configuration::Configuration;
use crate::format_text;
use crate::format_text::FormatError;
use crate::parser::Labels;
use crate::parser::Span;

type FormatResult = Result<Option<String>, FormatError>;

/// A vector allocated in the arena.
pub type BumpVec<'a, T> = dprint_core::formatting::bumpalo::collections::Vec<'a, T>;

/// The error the plugin that formats the code within a code block ran into,
/// along with where the code block was written.
///
/// The line it's reported on is worked out once the file has been generated,
/// where the text the file began with is known.
pub struct CodeBlockError {
  /// Where the code block starts within the text being generated.
  pub pos: usize,
  pub error: FormatError,
}

/// The line breaks that aren't written out, and the characters that end up
/// written against each other in their place.
///
/// Both are held by where the node beside the break begins or ends, in order,
/// so that one can be looked up by that.
#[derive(Default)]
pub struct DroppedBreaks {
  /// The last character written before the node beginning at each position.
  pub before: Vec<(usize, char)>,
  /// The first character written after the node ending at each position.
  pub after: Vec<(usize, char)>,
}

/// The runs of `*` and `_` within the block being written that could be read
/// as emphasis delimiters, which is what decides whether a text decoration can
/// be written with a character other than the one it was written with.
#[derive(Default)]
pub struct DelimiterRuns {
  /// Where each text decoration within the block sits, in order.
  pub decorations: Vec<Span>,
  /// Each run of a delimiter character within the text of the block that can
  /// open or close emphasis where it sits, with that character, in order.
  pub pairable: Vec<(Span, char)>,
  /// The length of each run of backticks within the text of the block, which
  /// a code span written after it with a run of the same length would be
  /// paired with.
  pub backticks: Vec<usize>,
}

impl DelimiterRuns {
  /// Whether a text decoration ends right where `start` is.
  pub fn has_decoration_ending_at(&self, start: usize) -> bool {
    self.decorations.iter().any(|span| span.end == start)
  }

  /// Whether a text decoration begins right where `end` is.
  pub fn has_decoration_starting_at(&self, end: usize) -> bool {
    self.decorations.iter().any(|span| span.start == end)
  }

  /// The decorations the one at `span` is written within, from outermost to
  /// innermost.
  pub fn decorations_around(&self, span: Span) -> impl Iterator<Item = Span> + '_ {
    self
      .decorations
      .iter()
      .copied()
      .filter(move |other| other.start < span.start && other.end > span.end)
  }

  /// Whether the text of the block holds a run of the character that can open
  /// or close emphasis, other than one written directly against the decoration
  /// at `span`.
  pub fn has_pairable_run_away_from(&self, span: Span, character: char) -> bool {
    self
      .pairable
      .iter()
      .any(|(run, c)| *c == character && run.end != span.start && run.start != span.end)
  }
}

/// What the paragraph being written has to be written with in order to be read
/// back as the paragraph it is.
pub struct ParagraphEscapes {
  /// The text the paragraph writes at the start of a line that would be read
  /// as the start of a block of its own.
  pub block_starts: Vec<BlockStartEscape>,
  /// Where each bit of text the paragraph writes at the start of a line
  /// starts.
  pub line_starts: LineStarts,
  /// Where the spaces sit that a line break can't be written in place of,
  /// since the paragraph's first line would then be read as a link reference
  /// definition (ex. the space after `/url` in `[name]: /url more`).
  pub definition_ends: DefinitionEnds,
  /// Where the paragraph ends, which bounds how far the text of one of its
  /// lines can run.
  pub end: usize,
}

/// Where the spaces after a link reference definition's destination and its
/// title sit, which are the only places a line break can turn a paragraph's
/// first line into one.
pub type DefinitionEnds = [Option<usize>; 2];

/// Where each bit of text a paragraph writes at the start of a line starts.
///
/// Only a hard break puts anything but a paragraph's first node at the start of
/// a line, so almost every paragraph has just the one. That one is held beside
/// the rest rather than in a vector of its own, which most paragraphs then
/// never need.
#[derive(Default)]
pub struct LineStarts {
  first: Option<usize>,
  rest: Vec<usize>,
}

impl LineStarts {
  pub fn push(&mut self, start: usize) {
    match self.first {
      None => self.first = Some(start),
      Some(_) => self.rest.push(start),
    }
  }

  pub fn contains(&self, start: usize) -> bool {
    self.first == Some(start) || self.rest.contains(&start)
  }
}

/// Where a backslash goes so that a bit of a paragraph's text isn't read as the
/// start of a block of its own.
#[derive(Clone, Copy)]
pub struct BlockStartEscape {
  /// Where the text that would be read that way starts.
  pub text_start: usize,
  /// Where within that text the backslash goes.
  pub position: usize,
  /// Whether the character at `position` is written as a character reference
  /// (ex. `&#63;`) rather than escaped with a backslash, which is for a
  /// character Python-Markdown doesn't take a backslash before.
  pub as_character_reference: bool,
}

/// Where a node sits among the ones around it, which decides how some of them
/// have to be written.
#[derive(Default, Clone, Copy)]
pub struct NodePosition {
  /// The marker of the list item the node is written directly after, which
  /// takes the place of the indentation its first line would have.
  pub marker: Option<ListItemMarker>,
  /// Whether the node is written directly after a task list marker, which
  /// begins a paragraph, so the node's first line reads as text of it whatever
  /// block it would start elsewhere.
  pub after_task_list_marker: bool,
  /// Whether a list is written directly above the node, which would take the
  /// indentation of anything indented into its last item.
  pub after_list: bool,
  /// Whether a paragraph is written directly above the node with no blank line
  /// between, which a line of dashes below would turn into a heading.
  pub after_paragraph: bool,
  /// Whether an html block written beside a task list marker is directly
  /// above the node with no blank line between. cmark-gfm reads it as the text
  /// of the task's paragraph, which a line of dashes below underlines.
  pub after_task_list_html: bool,
  /// Whether a link reference definition is written directly above the node
  /// with no blank line between, where the node's first line reads as text of
  /// the paragraph the definition began rather than as the block it would
  /// start on its own.
  pub after_definition: bool,
  /// Whether the node is written directly after a bare url, which GitHub's
  /// autolink extension carries on through anything up to the next whitespace.
  pub after_bare_url: bool,
  /// Whether the node is written directly after text an ignore comment keeps
  /// as it was, whose backslashes aren't escaped.
  pub after_ignored_text: bool,
}

/// The marker of a list item, which decides how what is written beside it may
/// be written.
#[derive(Clone, Copy)]
pub struct ListItemMarker {
  /// The character the item is marked with, where it is marked with one rather
  /// than numbered.
  pub char: Option<char>,
  /// Whether the indentation the item's content is written at lines up with
  /// the column its marker leaves the first line at. Where it doesn't, nothing
  /// that has to keep its own indentation can be written beside the marker.
  pub lines_up: bool,
  /// How many bullet markers of `char` the line the item begins on holds up to
  /// and including its own, where the line holds nothing else before it.
  pub bullets_beside: u32,
  /// How many columns past the item's indentation what comes before its
  /// content is read from where Python-Markdown starts it (see
  /// [`crate::parser::Item::python_markdown_start`]) is written at, which is
  /// where CommonMark starts it after a marker wider than that indentation.
  pub text_indent: u32,
}

#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoizedRcPathKind {
  StartIndent(u32),
  StartWithSingleIndent(u32),
  FinishIndent(u32),
}

pub struct Context<'a> {
  /// The arena the print items are allocated in.
  pub arena: &'a Arena,
  /// The pool the arena came from, which markdown within a code block is
  /// formatted with an arena of its own from.
  arena_pool: &'a ArenaPool,
  pub file_text: &'a str,
  pub configuration: &'a Configuration,
  /// The normalized labels of the file's link reference definitions, which
  /// what the formatter writes is read back against.
  link_labels: Labels<'a>,
  /// The labels of the file's footnote definitions.
  footnote_labels: Labels<'a>,
  /// The current indentation level of what's being printed out.
  pub indent_level: u32,
  /// How much further than the content of its list item the text beside a
  /// task list marker is indented, which every line of that text is written
  /// with.
  pub task_list_text_indent: u32,
  /// Where the node read as the text of the paragraph the last task list
  /// marker begins starts, which cmark-gfm reads that way even where it's a
  /// block of its own here (ex. an html comment beside the marker).
  task_list_text_start: Option<usize>,
  is_in_list_count: u32,
  /// The indentation level each surrounding block quote started at, from outermost to innermost.
  block_quote_base_indents: Vec<u32>,
  /// The start position of the first child of each surrounding block quote.
  block_quote_content_starts: Vec<Option<usize>>,
  text_wrap_disabled_count: u32,
  /// How many of the surrounding nodes may be written with newlines forced off
  /// (ex. a heading or a table cell).
  pub may_force_no_new_lines_count: u32,
  decorations_preserved_count: u32,
  enclosing_decoration: Option<Span>,
  /// Where the text that ends an atx heading starts, when the hashes it ends
  /// with have to be escaped so that they aren't read as the heading's closing
  /// sequence.
  escaped_closing_hashes: Option<usize>,
  /// Where each bit of text a paragraph writes at the start of a line starts,
  /// when it has to be escaped so that it isn't read as the start of a block
  /// of its own.
  escaped_block_starts: Vec<BlockStartEscape>,
  /// Where each bit of text written at the start of a line starts.
  line_start_texts: LineStarts,
  /// Where the spaces sit that can't be written as a line break, since the
  /// first line of the paragraph being written would then be read as a link
  /// reference definition.
  definition_ends: DefinitionEnds,
  /// Where the block being written ends, which bounds how far the text of one
  /// of its lines can run.
  block_end: Option<usize>,
  /// The line breaks between the nodes being written that aren't written out.
  dropped_breaks: DroppedBreaks,
  /// Whether the file holds a character of a script written without spaces,
  /// without which no line break is dropped.
  has_unspaced_script: bool,
  /// The delimiter runs of the block being written, once its content is being
  /// written.
  delimiter_runs: Option<DelimiterRuns>,
  /// The delimiter each text decoration is written with, by where it starts.
  decoration_delimiters: std::cell::RefCell<HashMap<usize, &'static str>>,
  /// The marker of the list item being generated.
  list_marker: ListItemMarker,
  /// How many columns past where CommonMark would put it the content of the
  /// list item or definition being generated is written at. A line written
  /// that far over is read back with those columns as its own indentation.
  content_pad: u32,
  /// Where the content of the list item or definition being generated starts
  /// being read from the column Python-Markdown starts it at, past which the
  /// source has none of `content_pad` left in it (see
  /// [`crate::parser::Item::python_markdown_start`]).
  content_pad_end: Option<usize>,
  /// The bullet markers the line the next list marker is written on already
  /// holds, where it holds nothing else: their character and how many.
  bullets_beside: Option<(char, u32)>,
  /// Where the node generated next sits.
  next_position: NodePosition,
  pub format_code_block_text: Box<dyn for<'b> FnMut(&str, &'b str, u32) -> FormatResult + 'a>,
  /// The first error a code block's plugin ran into, which fails the file once
  /// it's been generated when `codeBlock.raiseSyntaxErrors` is on.
  ///
  /// It's held outside the context so that it's still there to be read once
  /// the context has been dropped.
  code_block_error: Rc<RefCell<Option<CodeBlockError>>>,
  /// The range of the file the code blocks are formatted within, when only
  /// part of the file is being formatted.
  pub code_block_range: Option<std::ops::Range<usize>>,
  memoized_rc_paths: HashMap<MemoizedRcPathKind, Option<PrintItemPath<'a>>>,
  /// How much each of the paths above indents by, keyed by address, so that
  /// they can be told apart from the paths that hold generated content and
  /// what they do to the indentation is known without stepping into them.
  memoized_rc_path_indents: HashMap<usize, i32>,
}

impl MemoizedRcPathKind {
  /// How much the path made for this indents by.
  fn indent_delta(&self) -> i32 {
    match self {
      MemoizedRcPathKind::StartIndent(times) | MemoizedRcPathKind::StartWithSingleIndent(times) => *times as i32,
      MemoizedRcPathKind::FinishIndent(times) => -(*times as i32),
    }
  }
}

impl<'a> Context<'a> {
  pub fn new(
    arena: &'a Arena,
    arena_pool: &'a ArenaPool,
    file_text: &'a str,
    configuration: &'a Configuration,
    labels: (Labels<'a>, Labels<'a>),
    format_code_block_text: impl for<'b> FnMut(&str, &'b str, u32) -> FormatResult + 'a,
    code_block_error: Rc<RefCell<Option<CodeBlockError>>>,
  ) -> Context<'a> {
    let (link_labels, footnote_labels) = labels;
    Context {
      arena,
      arena_pool,
      file_text,
      configuration,
      link_labels,
      footnote_labels,
      indent_level: 0,
      task_list_text_indent: 0,
      task_list_text_start: None,
      is_in_list_count: 0,
      block_quote_base_indents: Vec::new(),
      block_quote_content_starts: Vec::new(),
      text_wrap_disabled_count: 0,
      may_force_no_new_lines_count: 0,
      decorations_preserved_count: 0,
      enclosing_decoration: None,
      escaped_closing_hashes: None,
      escaped_block_starts: Vec::new(),
      line_start_texts: LineStarts::default(),
      definition_ends: DefinitionEnds::default(),
      block_end: None,
      dropped_breaks: Default::default(),
      has_unspaced_script: has_unspaced_script(file_text),
      delimiter_runs: None,
      decoration_delimiters: std::cell::RefCell::new(HashMap::new()),
      list_marker: ListItemMarker {
        char: None,
        lines_up: true,
        bullets_beside: 0,
        text_indent: 0,
      },
      content_pad: 0,
      content_pad_end: None,
      bullets_beside: None,
      next_position: NodePosition::default(),
      format_code_block_text: Box::new(format_code_block_text),
      code_block_error,
      code_block_range: None,
      memoized_rc_paths: HashMap::new(),
      memoized_rc_path_indents: HashMap::new(),
    }
  }

  /// Allocates the text in the arena so it lives as long as the print items.
  pub fn alloc_str(&self, text: &str) -> &'a str {
    self.arena.bump().alloc_str(text)
  }

  /// Gets text that lives as long as the print items, which is only
  /// allocated in the arena when it's owned.
  pub fn alloc_cow_str(&self, text: Cow<'a, str>) -> &'a str {
    match text {
      Cow::Borrowed(text) => text,
      Cow::Owned(text) => self.alloc_str(&text),
    }
  }

  pub fn get_memoized_rc_path(&mut self, kind: MemoizedRcPathKind) -> Option<PrintItemPath<'a>> {
    if let Some(path) = self.memoized_rc_paths.get(&kind) {
      *path
    } else {
      let mut items = PrintItems::new(self.arena);
      match kind {
        MemoizedRcPathKind::StartIndent(times) => {
          for _ in 0..times {
            items.push_signal(Signal::StartIndent);
          }
        }
        MemoizedRcPathKind::StartWithSingleIndent(times) => {
          items.push_optional_path(self.get_memoized_rc_path(MemoizedRcPathKind::StartIndent(times)));
          for _ in 0..times {
            items.push_signal(Signal::SingleIndent);
          }
        }
        MemoizedRcPathKind::FinishIndent(times) => {
          for _ in 0..times {
            items.push_signal(Signal::FinishIndent);
          }
        }
      }
      let path = items.into_rc_path();
      self.memoized_rc_paths.insert(kind, path);
      if let Some(path) = path {
        self
          .memoized_rc_path_indents
          .insert(path as *const _ as usize, kind.indent_delta());
      }
      path
    }
  }

  /// Whether the path is one of the memoized paths handed out above, rather
  /// than a path holding generated content.
  pub fn is_memoized_rc_path(&self, path: PrintItemPath) -> bool {
    self.memoized_path_indent_delta(path).is_some()
  }

  /// How much the memoized path indents by, or `None` where the path holds
  /// generated content rather than indentation.
  pub fn memoized_path_indent_delta(&self, path: PrintItemPath) -> Option<i32> {
    self.memoized_rc_path_indents.get(&(path as *const _ as usize)).copied()
  }

  /// Marks being within a block quote whose content starts at `content_start`,
  /// providing the indentation level of every surrounding block quote (from
  /// outermost to innermost) to the provided function.
  pub fn mark_in_block_quotes<T>(
    &mut self,
    content_start: Option<usize>,
    func: impl FnOnce(&mut Context<'a>, &'a [u32]) -> T,
  ) -> T {
    let original_is_in_list_count = self.is_in_list_count;
    self.is_in_list_count = 0;
    // a block quote's marker may be indented, which takes up the padding
    let original_content_pad = std::mem::replace(&mut self.content_pad, 0);
    self.block_quote_base_indents.push(self.indent_level);
    self.block_quote_content_starts.push(content_start);
    let base_indents = self.arena.bump().alloc_slice_copy(&self.block_quote_base_indents);
    let items = func(self, base_indents);
    self.block_quote_content_starts.pop();
    self.block_quote_base_indents.pop();
    self.is_in_list_count = original_is_in_list_count;
    self.content_pad = original_content_pad;
    items
  }

  pub fn mark_in_list<T>(&mut self, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    self.is_in_list_count += 1;
    let items = func(self);
    self.is_in_list_count -= 1;
    items
  }

  pub fn is_in_list(&self) -> bool {
    self.is_in_list_count > 0
  }

  pub fn is_in_block_quote(&self) -> bool {
    !self.block_quote_base_indents.is_empty()
  }

  /// Whether the position is where the innermost block quote's content starts.
  pub fn is_block_quote_content_start(&self, pos: usize) -> bool {
    self.block_quote_content_starts.last().copied().flatten() == Some(pos)
  }

  /// Whether the position at `index` is preceded by a blank line, accounting for
  /// the block quote markers that prefix a blank line inside a block quote.
  pub fn has_leading_blankline(&self, index: usize) -> bool {
    self.get_leading_blank_lines(index) > 0
  }

  /// The number of blank lines that precede the position at `index`, limited to
  /// the configured maximum.
  pub fn get_leading_blank_lines(&self, index: usize) -> u32 {
    get_leading_blank_lines(
      index,
      self.file_text,
      self.is_in_block_quote(),
      self.configuration.max_blank_lines,
    )
  }

  /// Generates what may end up written with newlines forced off, where a line
  /// break has to be written as a condition on whether they are.
  pub fn with_maybe_no_new_lines<T>(&mut self, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    self.may_force_no_new_lines_count += 1;
    let items = func(self);
    self.may_force_no_new_lines_count -= 1;
    items
  }

  pub fn with_no_text_wrap<T>(&mut self, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    self.text_wrap_disabled_count += 1;
    let items = func(self);
    self.text_wrap_disabled_count -= 1;
    items
  }

  /// Generates the content of the list item the marker belongs to.
  pub fn mark_in_list_item<T>(&mut self, marker: ListItemMarker, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    let previous = std::mem::replace(&mut self.list_marker, marker);
    let result = func(self);
    self.list_marker = previous;
    result
  }

  /// Generates the content of a list item or definition that's written `pad`
  /// columns past where CommonMark would put it.
  pub fn with_content_pad<T>(&mut self, pad: u32, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    let previous = std::mem::replace(&mut self.content_pad, pad);
    let previous_end = self.content_pad_end.take();
    let result = func(self);
    self.content_pad = previous;
    self.content_pad_end = previous_end;
    result
  }

  /// Generates the content of a list item or definition, which is read from the
  /// column Python-Markdown starts it at from `start` on.
  pub fn with_content_pad_end<T>(&mut self, start: Option<usize>, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    let previous = std::mem::replace(&mut self.content_pad_end, start);
    let result = func(self);
    self.content_pad_end = previous;
    result
  }

  /// How many leading spaces of a block's first line are only there because
  /// the content holding it is written further over than CommonMark would put
  /// it, which reading the block back counts as the block's own.
  pub fn content_pad_len(&self, text: &str, position: usize) -> usize {
    let spaces = text.len() - text.trim_start_matches(' ').len();
    std::cmp::min(spaces, self.content_pad(position))
  }

  /// How many columns past where CommonMark would put it the content being
  /// generated is written at, as the source still has them at `position`.
  pub fn content_pad(&self, position: usize) -> usize {
    match self.content_pad_end {
      Some(end) if position >= end => 0,
      _ => self.content_pad as usize,
    }
  }

  /// Marks that a list item's marker was just written out, so that what comes
  /// directly after it can tell it will be sitting beside it.
  pub fn mark_marker_beside(&mut self) {
    self.next_position.marker = Some(self.list_marker);
  }

  /// Marks that a task list marker was just written out, so that the node
  /// starting at `start`, which comes directly after it, can tell it will be
  /// read as the text of a paragraph.
  pub fn mark_after_task_list_marker(&mut self, start: usize) {
    self.next_position.after_task_list_marker = true;
    self.task_list_text_start = Some(start);
  }

  /// Whether the node starting here is read as the text of the paragraph a
  /// task list marker begins.
  pub fn is_task_list_text(&self, start: usize) -> bool {
    self.task_list_text_start == Some(start)
  }

  /// The marker of the list item being generated.
  pub fn list_item_marker(&self) -> ListItemMarker {
    self.list_marker
  }

  /// Marks that the next list marker written sits on a line that holds `count`
  /// bullet markers of `character` before it and nothing else.
  pub fn mark_bullets_beside(&mut self, character: char, count: u32) {
    self.bullets_beside = Some((character, count));
  }

  /// The bullet markers the line the next list marker is written on already
  /// holds, cleared so that only that marker sees them.
  pub fn take_bullets_beside(&mut self) -> Option<(char, u32)> {
    self.bullets_beside.take()
  }

  /// Marks that a paragraph was just written out with nothing between it and
  /// what comes next, which a line of dashes would underline into a heading.
  pub fn mark_after_paragraph(&mut self) {
    self.next_position.after_paragraph = true;
  }

  /// Marks that an html block written beside a task list marker was just
  /// written out with nothing between it and what comes next.
  pub fn mark_after_task_list_html(&mut self) {
    self.next_position.after_task_list_html = true;
  }

  /// Marks that a list was just written out, which would take the indentation
  /// of whatever follows it for its own content.
  pub fn mark_after_list(&mut self) {
    self.next_position.after_list = true;
  }

  /// Marks that a link reference definition was just written out with nothing
  /// between it and what comes next, which is read as the paragraph the
  /// definition began.
  pub fn mark_after_definition(&mut self) {
    self.next_position.after_definition = true;
  }

  /// Marks that text ending with a bare url was just written out with nothing
  /// between it and what comes next, which GitHub reads into the url.
  pub fn mark_after_bare_url(&mut self) {
    self.next_position.after_bare_url = true;
  }

  /// Marks that text an ignore comment keeps as it was was just written out.
  pub fn mark_after_ignored_text(&mut self) {
    self.next_position.after_ignored_text = true;
  }

  /// Where the node generated next sits, clearing it so that only that node
  /// sees it.
  pub fn take_position(&mut self) -> NodePosition {
    std::mem::take(&mut self.next_position)
  }

  /// How many block quotes surround what's being generated.
  pub fn block_quote_depth(&self) -> usize {
    self.block_quote_base_indents.len()
  }

  /// The indentation of what's being generated beyond the block quote it is
  /// within, which is what the list items inside that quote write.
  pub fn indent_within_block_quote(&self) -> u32 {
    self.indent_level - self.block_quote_base_indents.last().copied().unwrap_or(0)
  }

  /// Writes out the text decorations within with the characters they were
  /// written with, which the name of a reference depends on.
  pub fn with_preserved_decorations<T>(&mut self, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    self.decorations_preserved_count += 1;
    let result = func(self);
    self.decorations_preserved_count -= 1;
    result
  }

  /// Runs within the content of a text decoration, so that the ones nested in
  /// it know where its own delimiters sit beside them.
  pub fn with_enclosing_decoration<T>(&mut self, content: Option<Span>, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    let previous = std::mem::replace(&mut self.enclosing_decoration, content);
    let result = func(self);
    self.enclosing_decoration = previous;
    result
  }

  /// Generates the content of an atx heading, whose text at `start` ends with
  /// hashes that would otherwise close the heading.
  pub fn with_escaped_closing_hashes<T>(
    &mut self,
    start: Option<usize>,
    func: impl FnOnce(&mut Context<'a>) -> T,
  ) -> T {
    let previous = std::mem::replace(&mut self.escaped_closing_hashes, start);
    let result = func(self);
    self.escaped_closing_hashes = previous;
    result
  }

  /// Whether the text starting here ends an atx heading with hashes that have
  /// to be escaped.
  pub fn is_escaping_closing_hashes(&self, start: usize) -> bool {
    self.escaped_closing_hashes == Some(start)
  }

  /// Generates the content of a paragraph, which `escapes` says has to be
  /// written with backslashes in order to be read back as one.
  pub fn with_paragraph_escapes<T>(
    &mut self,
    escapes: ParagraphEscapes,
    func: impl FnOnce(&mut Context<'a>) -> T,
  ) -> T {
    let previous_starts = std::mem::replace(&mut self.escaped_block_starts, escapes.block_starts);
    let previous_line_starts = std::mem::replace(&mut self.line_start_texts, escapes.line_starts);
    let previous_definition_ends = std::mem::replace(&mut self.definition_ends, escapes.definition_ends);
    let previous_end = self.block_end.replace(escapes.end);
    let result = func(self);
    self.escaped_block_starts = previous_starts;
    self.line_start_texts = previous_line_starts;
    self.definition_ends = previous_definition_ends;
    self.block_end = previous_end;
    result
  }

  /// Whether the space at the position can't be written as a line break,
  /// which would leave the paragraph's first line reading as a link reference
  /// definition.
  pub fn is_definition_end(&self, position: usize) -> bool {
    self.definition_ends.contains(&Some(position))
  }

  /// Whether a space within the span can't be written as a line break, which
  /// would leave the paragraph's first line reading as a link reference
  /// definition.
  pub fn has_definition_end_within(&self, span: Span) -> bool {
    self
      .definition_ends
      .iter()
      .flatten()
      .any(|end| span.start < *end && *end < span.end)
  }

  /// The text from `start` through to the end of the block being written,
  /// which is how far a line of it can run on.
  pub fn text_from(&self, start: usize, fallback_end: usize) -> &str {
    let end = self.block_end.filter(|end| *end >= start).unwrap_or(fallback_end);
    &self.file_text[start..end]
  }

  /// Whether what starts here is written at the start of a line, with nothing
  /// before it on that line.
  pub fn is_line_start(&self, start: usize) -> bool {
    self.line_start_texts.contains(start)
  }

  /// Whether the position sits within the block being written, before the
  /// end of it.
  pub fn is_within_block(&self, position: usize) -> bool {
    self.block_end.is_some_and(|end| position < end)
  }

  /// Whether the file holds a character of a script written without spaces
  /// between its words.
  pub fn has_unspaced_script(&self) -> bool {
    self.has_unspaced_script
  }

  /// Generates a run of nodes, `dropped` holding the line breaks within it and
  /// everything nested in it that aren't written out.
  pub fn with_dropped_breaks<T>(&mut self, dropped: DroppedBreaks, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    let previous = std::mem::replace(&mut self.dropped_breaks, dropped);
    let result = func(self);
    self.dropped_breaks = previous;
    result
  }

  /// Generates a run of nodes, `runs` holding the delimiter runs of the block
  /// they belong to -- or nothing, where the nodes are blocks of their own.
  pub fn with_delimiter_runs<T>(&mut self, runs: Option<DelimiterRuns>, func: impl FnOnce(&mut Context<'a>) -> T) -> T {
    let previous = std::mem::replace(&mut self.delimiter_runs, runs);
    let result = func(self);
    self.delimiter_runs = previous;
    result
  }

  /// The delimiter runs of the block being written, if its content is what's
  /// being written.
  pub fn delimiter_runs(&self) -> Option<&DelimiterRuns> {
    self.delimiter_runs.as_ref()
  }

  /// Whether the line break written before the node starting here is dropped
  /// rather than written out.
  pub fn drops_break_before(&self, start: usize) -> bool {
    self
      .dropped_breaks
      .before
      .binary_search_by_key(&start, |(at, _)| *at)
      .is_ok()
  }

  /// Whether the line break written after the node ending here is dropped
  /// rather than written out.
  pub fn drops_break_after(&self, end: usize) -> bool {
    self
      .dropped_breaks
      .after
      .binary_search_by_key(&end, |(at, _)| *at)
      .is_ok()
  }

  /// The character written directly before the node starting here, where the
  /// line break between them is dropped.
  pub fn char_written_before(&self, start: usize) -> Option<char> {
    self.written_char(&self.dropped_breaks.before, start)
  }

  /// The character written directly after the node ending here, where the line
  /// break between them is dropped.
  pub fn char_written_after(&self, end: usize) -> Option<char> {
    self.written_char(&self.dropped_breaks.after, end)
  }

  fn written_char(&self, at: &[(usize, char)], position: usize) -> Option<char> {
    // a break that is kept is still written out, so nothing moves against it
    if self.configuration.text_wrap.keeps_line_breaks() || !self.configuration.wrap_unspaced_scripts.is_enabled() {
      return None;
    }
    at.binary_search_by_key(&position, |(at, _)| *at)
      .ok()
      .map(|index| at[index].1)
  }

  /// Where a backslash goes in the text starting here, when it is written
  /// where a block would start and has to be escaped.
  pub fn block_start_escape_at(&self, start: usize) -> Option<BlockStartEscape> {
    self
      .escaped_block_starts
      .iter()
      .find(|escape| escape.text_start == start)
      .copied()
  }

  pub fn enclosing_decoration(&self) -> Option<Span> {
    self.enclosing_decoration
  }

  /// The delimiter the decoration starting at `start` is written with, worked
  /// out once and kept.
  ///
  /// What one decoration is written with depends on what the ones nested in it
  /// are, so this is what keeps a deeply nested run of them from being worked
  /// out over and over.
  pub fn decoration_delimiter(&self, start: usize, resolve: impl FnOnce() -> &'static str) -> &'static str {
    if let Some(delimiter) = self.decoration_delimiters.borrow().get(&start) {
      return delimiter;
    }
    let delimiter = resolve();
    self.decoration_delimiters.borrow_mut().insert(start, delimiter);
    delimiter
  }

  /// The delimiter the decoration starting at `start` is written with, if that
  /// has been worked out already.
  pub fn resolved_decoration_delimiter(&self, start: usize) -> Option<&'static str> {
    self.decoration_delimiters.borrow().get(&start).copied()
  }

  /// Whether the html is the comment that turns off formatting for the node
  /// written after it.
  pub fn is_ignore_comment(&self, html_text: &str) -> bool {
    is_ignore_comment(html_text, &self.configuration.ignore_directive)
  }

  /// Whether the html is the comment that turns off formatting until the
  /// matching end comment.
  pub fn is_ignore_start_comment(&self, html_text: &str) -> bool {
    is_ignore_comment(html_text, &self.configuration.ignore_start_directive)
  }

  /// Whether the html is the comment that turns formatting back on.
  pub fn is_ignore_end_comment(&self, html_text: &str) -> bool {
    is_ignore_comment(html_text, &self.configuration.ignore_end_directive)
  }

  /// Whether the html holds a comment that turns formatting off.
  ///
  /// A block of html is written out as it was when it holds one, because the
  /// text an ignore comment covers can be within the block rather than being
  /// a node of the document the block sits in.
  pub fn has_ignore_comment(&self, html_text: &str) -> bool {
    [
      &self.configuration.ignore_directive,
      &self.configuration.ignore_start_directive,
      &self.configuration.ignore_end_directive,
      &self.configuration.ignore_file_directive,
    ]
    .iter()
    .any(|directive| html_text.contains(directive.as_str()))
  }

  pub fn is_preserving_decorations(&self) -> bool {
    self.decorations_preserved_count > 0
  }

  pub fn is_text_wrap_disabled(&self) -> bool {
    self.text_wrap_disabled_count > 0
  }

  /// Keeps the error a code block's plugin ran into, when it's the first, so
  /// that it can fail the file once it's been generated.
  pub fn mark_code_block_error(&mut self, pos: usize, error: FormatError) {
    let mut code_block_error = self.code_block_error.borrow_mut();
    if code_block_error.is_none() {
      *code_block_error = Some(CodeBlockError { pos, error });
    }
  }

  /// Whether the code within the span is formatted, which it isn't when only
  /// part of the file is being formatted and the span starts outside of that
  /// part. Only the start is checked since the span of a code block can reach
  /// past the end of the lines that are formatted (ex. the blank lines an
  /// unclosed fence holds at the end of the file).
  pub fn is_in_code_block_range(&self, span: Span) -> bool {
    self
      .code_block_range
      .as_ref()
      .is_none_or(|range| range.start <= span.start && span.start < range.end)
  }

  pub fn format_text<'b>(&mut self, tag: &str, text: &'b str) -> FormatResult {
    let line_width = std::cmp::max(10, self.configuration.line_width as i32 - self.indent_level as i32) as u32;

    if is_markdown_tag(tag) {
      // the code block's indentation takes up some of the line
      let configuration = if line_width == self.configuration.line_width {
        Cow::Borrowed(self.configuration)
      } else {
        Cow::Owned(Configuration {
          line_width,
          ..self.configuration.clone()
        })
      };
      format_text(text, &configuration, self.arena_pool, |tag, file_text, line_width| {
        (self.format_code_block_text)(tag, file_text, line_width)
      })
    } else {
      (self.format_code_block_text)(tag, text, line_width)
    }
  }

  /// The normalized labels of the file's link reference definitions.
  pub fn link_labels(&self) -> Labels<'a> {
    self.link_labels
  }

  /// The labels of the file's footnote definitions.
  pub fn footnote_labels(&self) -> Labels<'a> {
    self.footnote_labels
  }

  pub fn get_new_lines_in_range(&self, start: usize, end: usize) -> u32 {
    if end < start {
      return 0;
    } // ignore

    count_new_lines(&self.file_text[start..end])
  }
}

/// Whether the text holds a character of a script written without spaces
/// between its words.
fn has_unspaced_script(text: &str) -> bool {
  // the lowest of those characters is U+2E80 (see `is_unspaced_script`), so each one is
  // encoded starting with a byte of at least 0xE2 and only the chunks holding one are decoded
  const CHUNK: usize = 64;
  let bytes = text.as_bytes();
  let mut start = 0;
  while start < bytes.len() {
    let end = (start + CHUNK).min(bytes.len());
    if bytes[start..end].iter().fold(0, |max, b| max.max(*b)) >= 0xE2 {
      let mut from = start;
      while !text.is_char_boundary(from) {
        from -= 1;
      }
      let mut to = (end + 3).min(bytes.len());
      while !text.is_char_boundary(to) {
        to -= 1;
      }
      if text[from..to].chars().any(crate::generation::utils::is_unspaced_script) {
        return true;
      }
    }
    start = end;
  }
  false
}

/// Whether the code block tag says the code is markdown, ignoring case.
fn is_markdown_tag(tag: &str) -> bool {
  // a character outside of ascii can still lower case to one within it (ex. the
  // kelvin sign), so only an ascii tag is compared without lower casing it
  if tag.is_ascii() {
    tag.eq_ignore_ascii_case("markdown") || tag.eq_ignore_ascii_case("md")
  } else {
    matches!(tag.to_lowercase().as_str(), "markdown" | "md")
  }
}
