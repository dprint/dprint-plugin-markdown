use dprint_core::formatting::bumpalo;
use dprint_core::formatting::bumpalo::collections::CollectIn;
use dprint_core::formatting::condition_resolvers;
use dprint_core::formatting::conditions::*;
use dprint_core::formatting::ir_helpers::*;
use dprint_core::formatting::*;
use dprint_core_macros::sc;
use std::borrow::Cow;
use std::sync::LazyLock;
use unicode_width::UnicodeWidthStr;

use super::common::*;
use super::gen_types::*;
use super::utils;
use crate::configuration::*;

pub fn generate<'a>(node: &Node<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let position = context.take_position();
  match node {
    Node::SourceFile(node) => gen_source_file(node, context),
    Node::Heading(node) => gen_heading(node, position, context),
    Node::Paragraph(node) => gen_paragraph(node, position, context),
    Node::BlockQuote(node) => gen_block_quote(node, context),
    Node::CodeBlock(node) => gen_code_block(node, position, context),
    Node::Code(node) => gen_code(node, context),
    Node::Text(node) => gen_text(node, context),
    Node::TextDecoration(node) => gen_text_decoration(node, context),
    Node::Html(node) => gen_html(node, context),
    Node::DisplayMath(node) => gen_display_math(node, context),
    Node::InlineMath(node) => gen_inline_math(node, context),
    Node::FootnoteReference(node) => gen_footnote_reference(node, context),
    Node::FootnoteDefinition(node) => gen_footnote_definition(node, context),
    Node::PythonMarkdownBlock(node) => gen_python_markdown_block(node, context),
    Node::InlineLink(node) => gen_inline_link(node, context),
    Node::ReferenceLink(node) => gen_reference_link(node, context),
    Node::ShortcutLink(node) => gen_shortcut_link(node, context),
    Node::AutoLink(node) => gen_auto_link(node, context),
    Node::LinkReference(node) => gen_link_reference(node, context),
    Node::InlineImage(node) => gen_inline_image(node, context),
    Node::ReferenceImage(node) => gen_reference_image(node, context),
    Node::ShortcutImage(node) => gen_shortcut_image(node, context),
    Node::List(node) => gen_list(node, false, context),
    Node::Item(node) => gen_item(node, context),
    Node::DefinitionList(node) => gen_definition_list(node, context),
    Node::DefinitionListTitle(_) => unreachable!("this should be handled by gen_definition_list"),
    Node::DefinitionListDefinition(_) => unreachable!("this should be handled by gen_definition_list"),
    Node::TaskListMarker(_) => unreachable!("this should be handled by gen_paragraph"),
    Node::HorizontalRule(node) => gen_horizontal_rule(node, position, context),
    Node::SoftBreak(_) => PrintItems::new(context.arena),
    Node::HardBreak(node) => gen_hard_break(node, position, context),
    Node::Table(node) => gen_table(node, context),
    Node::TableHead(_) => unreachable!(),
    Node::TableRow(_) => unreachable!(),
    Node::TableCell(node) => gen_table_cell(node, context),
    Node::MetadataBlock(node) => gen_metadata_block(node, context),
  }
}

fn gen_source_file<'a>(source_file: &SourceFile<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);

  items.extend(gen_nodes(source_file.children, context));

  items.push_condition(if_true(
    "endOfFileNewLine",
    context
      .arena
      .alloc_resolver(|context| Some(context.writer_info.column_number > 0 || context.writer_info.line_number > 0)),
    Signal::NewLine.into_print_items(context.arena),
  ));

  items
}

fn gen_nodes<'a>(nodes: &[Node<'a>], context: &mut Context<'a>) -> PrintItems<'a> {
  let Some(first) = nodes.first() else {
    return PrintItems::new(context.arena);
  };
  let dropped = dropped_breaks(nodes, context);
  context.with_dropped_breaks(dropped, |context| {
    // the delimiter runs are gathered for the whole of a block's content, so
    // the nodes nested within that content are written with the ones already
    // gathered
    if !is_inline_node(first) {
      context.with_delimiter_runs(None, |context| gen_nodes_within_breaks(nodes, context))
    } else if context.delimiter_runs().is_some() {
      gen_nodes_within_breaks(nodes, context)
    } else {
      let runs = delimiter_runs(nodes, context);
      let needs_checking = decorations_need_checking(nodes, &runs, context);
      let items = context.with_delimiter_runs(Some(runs), |context| gen_nodes_within_breaks(nodes, context));
      if needs_checking {
        gen_checked_decorations(nodes, items, context)
      } else {
        items
      }
    }
  })
}

/// Whether the decorations of a block's content have to be read back out of
/// what it is written as, to make sure they are the ones the file held.
///
/// The delimiter each decoration is written with is chosen by what sits beside
/// it, one decoration at a time. A decoration on its own is safe that way, but
/// where runs of delimiter characters meet -- a decoration beside another, a
/// run left over from what a decoration was read out of, a run against a hard
/// break that is written differently -- how they pair up is decided by all of
/// them together, which is what a reader is asked about here.
fn decorations_need_checking(nodes: &[Node], runs: &DelimiterRuns, context: &Context) -> bool {
  // the text of a reference is written as it was, so there is nothing to check
  if context.is_preserving_decorations() {
    return false;
  }
  !runs.pairable.is_empty() || runs.decorations.len() > 1 || (!runs.decorations.is_empty() && holds_hard_break(nodes))
}

fn holds_hard_break(nodes: &[Node]) -> bool {
  nodes
    .iter()
    .any(|node| matches!(node, Node::HardBreak(_)) || holds_hard_break(node.children()))
}

/// Writes a block's content so that its decorations read back as they were:
/// as `items` where they already do, otherwise with the decorations and hard
/// breaks written as they were in the file, and failing that as the text of
/// the file itself.
fn gen_checked_decorations<'a>(nodes: &[Node<'a>], items: PrintItems<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let (items, rendered) = clone_items(items);
  if reads_back_decorations(nodes, rendered, context) {
    return items;
  }
  let preserved = context.with_preserved_decorations(|context| gen_nodes(nodes, context));
  let (preserved, rendered) = clone_items(preserved);
  if reads_back_decorations(nodes, rendered, context) {
    return preserved;
  }
  let (Some(first), Some(last)) = (nodes.first(), nodes.last()) else {
    return preserved;
  };
  gen_ignored_text(&context.file_text[first.span().start..last.span().end], false, context)
}

/// Whether the decorations read out of the text the items print as are the
/// ones the nodes hold.
fn reads_back_decorations<'a>(nodes: &[Node], items: PrintItems<'a>, context: &Context<'a>) -> bool {
  let line_width = context
    .configuration
    .line_width
    .saturating_sub(context.indent_level)
    .max(10);
  let text = print(
    items,
    PrintOptions {
      indent_width: 0,
      max_width: line_width,
      use_tabs: false,
      new_line_text: "\n",
      output_capacity: 0,
    },
  );
  let read = crate::parser::parse_inline_content(
    &text,
    context.arena.bump(),
    context.link_labels(),
    context.footnote_labels(),
  );
  written_decorations(read) == written_decorations(nodes)
}

/// The decorations within the nodes in the order they are written, each as its
/// kind and the text it holds.
fn written_decorations(nodes: &[Node]) -> Vec<(TextDecorationKind, String)> {
  let mut decorations = Vec::new();
  push_written_decorations(nodes, &mut decorations);
  decorations
}

fn push_written_decorations(nodes: &[Node], decorations: &mut Vec<(TextDecorationKind, String)>) {
  for node in nodes {
    if let Node::TextDecoration(decoration) = node {
      decorations.push((decoration.kind, written_content(decoration.children)));
    }
    push_written_decorations(node.children(), decorations);
  }
}

/// The text the nodes hold, apart from what formatting may change about it:
/// the backslashes of escapes, and whitespace. The delimiters of a code span
/// and the destination of a link aren't text the nodes hold, so they don't come
/// into it either.
fn written_content(nodes: &[Node]) -> String {
  let mut content = String::new();
  push_written_content(nodes, &mut content);
  content
}

fn push_written_content(nodes: &[Node], content: &mut String) {
  for node in nodes {
    match node {
      Node::Text(text) => content.extend(text.text.chars().filter(|c| *c != '\\' && !c.is_whitespace())),
      Node::Code(code) => content.extend(code.code.chars().filter(|c| !c.is_whitespace())),
      _ => {}
    }
    push_written_content(node.children(), content);
  }
}

/// The runs of delimiter characters within the content of a block, which
/// decide whether a text decoration within it can be written with a character
/// other than the one it was written with. See [`decoration_delimiter`].
fn delimiter_runs(nodes: &[Node], context: &Context) -> DelimiterRuns {
  let mut runs = DelimiterRuns::default();
  push_delimiter_runs(nodes, context, &mut runs);
  runs
}

fn push_delimiter_runs(nodes: &[Node], context: &Context, runs: &mut DelimiterRuns) {
  for node in nodes {
    match node {
      Node::TextDecoration(decoration) => runs.decorations.push(decoration.span),
      Node::Text(text) => {
        push_pairable_runs(text.span, context.file_text, &mut runs.pairable);
        push_backtick_runs(text.text, &mut runs.backticks);
      }
      _ => {}
    }
    // a block nested within the content is written with runs of its own
    if is_inline_node(node) {
      push_delimiter_runs(node.children(), context, runs);
    }
  }
}

/// Pushes each run of `*` or `_` within the text at `span` that can open or
/// close emphasis where it sits, which is decided by the characters of the
/// file on either side of the run.
fn push_pairable_runs(span: Span, file_text: &str, pairable: &mut Vec<(Span, char)>) {
  for (start, end, c) in unescaped_delimiter_runs(span.text(file_text)) {
    let (start, end) = (span.start + start, span.start + end);
    let surroundings = Surroundings {
      before: file_text[..start].chars().next_back(),
      after: file_text[end..].chars().next(),
    };
    if run_can_pair(surroundings, c) {
      pairable.push((Span::new(start, end), c));
    }
  }
}

/// Pushes the length of each run of backticks within the text that isn't
/// escaped, which is a run a code span's delimiter could be paired with.
fn push_backtick_runs(text: &str, runs: &mut Vec<usize>) {
  if memchr::memchr(b'`', text.as_bytes()).is_none() {
    return;
  }
  // both characters are ascii, so they're never a byte of another character
  let mut count = 0;
  let mut is_escaped = false;
  for byte in text.bytes() {
    if byte == b'`' && !is_escaped {
      count += 1;
      continue;
    }
    if count > 0 {
      runs.push(count);
      count = 0;
    }
    is_escaped = byte == b'\\' && !is_escaped;
  }
  if count > 0 {
    runs.push(count);
  }
}

/// The line breaks within the nodes, and everything nested in them, that
/// aren't written out -- which is where a break between two characters of a
/// script written without spaces reads as nothing at all.
///
/// These are worked out once for the whole tree before any of it is written,
/// so that everything written from it agrees about what ends up beside what.
/// The delimiters a text decoration is written with are chosen by the
/// characters on either side of it, and a decoration nested within another is
/// asked for its delimiters while the run it belongs to is still being
/// measured -- so nothing below here may be left out.
fn dropped_breaks(nodes: &[Node], context: &Context) -> DroppedBreaks {
  let mut dropped = DroppedBreaks::default();
  // a reference is matched by the text of its label, so a break written within
  // one is part of what it's matched by and has to stay
  if context.is_preserving_decorations() || !context.has_unspaced_script() {
    return dropped;
  }
  push_dropped_breaks(nodes, context, &mut dropped);
  dropped.before.sort_by_key(|(at, _)| *at);
  dropped.after.sort_by_key(|(at, _)| *at);
  dropped
}

fn push_dropped_breaks(nodes: &[Node], context: &Context, dropped: &mut DroppedBreaks) {
  let mut last_node: Option<&Node> = None;
  for node in nodes.iter().filter(|node| !matches!(node, Node::SoftBreak(_))) {
    if let Some(last_node) = last_node {
      let between = (last_node.span().end, node.span().start);
      if context.get_new_lines_in_range(between.0, between.1) == 1 && drops_break_between(last_node, node, context) {
        let before = last_node.span().text(context.file_text).chars().last();
        let after = node.span().text(context.file_text).chars().next();
        if let (Some(before), Some(after)) = (before, after) {
          dropped.before.push((node.span().start, before));
          dropped.after.push((last_node.span().end, after));
        }
      }
    }
    last_node = Some(node);
    if let Some(children) = written_children(node) {
      push_dropped_breaks(children, context, dropped);
    }
  }
}

/// Whether the node is written within a paragraph rather than as a block.
fn is_inline_node(node: &Node) -> bool {
  if let Node::Html(html) = node {
    return !html.is_block;
  }
  matches!(
    node,
    Node::Code(_)
      | Node::SoftBreak(_)
      | Node::HardBreak(_)
      | Node::TextDecoration(_)
      | Node::FootnoteReference(_)
      | Node::InlineLink(_)
      | Node::ReferenceLink(_)
      | Node::ShortcutLink(_)
      | Node::AutoLink(_)
      | Node::Text(_)
      | Node::InlineImage(_)
      | Node::ReferenceImage(_)
      | Node::ShortcutImage(_)
      | Node::InlineMath(_)
      | Node::DisplayMath(_)
  )
}

/// The nodes written within this one, which hold breaks of their own.
fn written_children<'a>(node: &'a Node<'a>) -> Option<&'a [Node<'a>]> {
  match node {
    Node::TextDecoration(node) => Some(node.children),
    Node::InlineLink(node) => Some(node.children),
    // a reference link is matched by the text of its label, so a break written
    // within one is part of what it's matched by and has to stay
    _ => None,
  }
}

/// Whether a line can be broken between two characters of a script written
/// without spaces, which needs both to belong to such a script and neither to
/// be a mark that has to stay with the character beside it.
fn can_break_between_unspaced_script_chars(last: char, next: char) -> bool {
  utils::is_unspaced_script(last)
    && utils::is_unspaced_script(next)
    && !utils::forbids_line_break_after(last)
    && !utils::forbids_line_break_before(next)
}

/// Whether a line can be broken between two adjacent inline nodes with no
/// whitespace written between them, keeping the break symmetric with what
/// [`dropped_breaks`] drops on a second pass.
fn can_break_between_adjacent_unspaced_nodes(last_node: &Node, node: &Node, context: &Context) -> bool {
  context.configuration.wrap_unspaced_scripts
    && wraps_at_the_line_width(context)
    // `dropped_breaks` returns empty when preserving decorations, so a break
    // inserted here would not be dropped on a second pass
    && !context.is_preserving_decorations()
    // when line breaks are kept (ex. `maintainAndWrap`), `char_written_before`
    // and `char_written_after` return `None`, so inserting a new break beside a
    // decoration could change its chosen delimiter on a second pass
    && !(context.configuration.text_wrap.keeps_line_breaks()
      && (matches!(last_node, Node::TextDecoration(_)) || matches!(node, Node::TextDecoration(_))))
    && !is_callout_node(last_node, context)
    && !starts_block_at_line_start(node, context)
    && !node.starts_with_list_word()
    && !ends_with_literal_backslash(last_node)
    && !matches!(node, Node::Html(_) | Node::LinkReference(_))
    && !ends_with_python_markdown_marker(last_node, context)
    && drops_break_between(last_node, node, context)
    && matches!(
      (last_node.last_read_char(), node.first_read_char()),
      (Some(last), Some(next)) if can_break_between_unspaced_script_chars(last, next)
    )
}

/// Whether the line break between the two nodes reads as nothing, and so is
/// dropped rather than written out as the space it would otherwise read as.
fn drops_break_between(last_node: &Node, node: &Node, context: &Context) -> bool {
  last_node.ends_with_unspaced_script()
    && node.starts_with_unspaced_script()
    && can_be_written_beside(last_node, node, context.file_text)
}

/// Whether the line break between the two nodes is kept where it was written,
/// which is what a break between two characters of a script written without
/// spaces gets when the formatter is leaving such breaks alone, even where the
/// nodes couldn't be drawn together (ex. two decorations whose delimiters would
/// run into each other).
fn keeps_break_between(last_node: &Node, node: &Node, context: &Context) -> bool {
  !context.configuration.wrap_unspaced_scripts
    && !context.configuration.text_wrap.keeps_line_breaks()
    && last_node.ends_with_unspaced_script()
    && node.starts_with_unspaced_script()
}

fn gen_nodes_within_breaks<'a>(nodes: &[Node<'a>], context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);

  let mut last_node: Option<&Node> = None;
  let mut node_iterator = nodes.iter().filter(|n| !matches!(n, Node::SoftBreak(_)));

  while let Some(mut node) = node_iterator.next() {
    // handle alternate lists
    if let Some(Node::List(last_list)) = &last_node {
      if let Node::List(list) = &node {
        if last_list.start_index.is_some() == list.start_index.is_some() {
          items.extend(get_conditional_blank_line(node, context));
          items.extend(gen_list(list, true, context));
          if let Some(current_node) = node_iterator.next() {
            last_node = Some(node);
            node = current_node;
          } else {
            break;
          }
        }
      }
    }

    // todo: this area needs to be thought out more
    if let Some(last_node) = last_node {
      if matches!(
        node,
        Node::Heading(_)
          | Node::Paragraph(_)
          | Node::CodeBlock(_)
          | Node::FootnoteDefinition(_)
          | Node::PythonMarkdownBlock(_)
          | Node::HorizontalRule(_)
          | Node::List(_)
          | Node::DefinitionList(_)
          | Node::Table(_)
          | Node::BlockQuote(_)
      ) {
        if matches!(last_node, Node::LinkReference(_)) && continues_definition(node, context.file_text) {
          // the paragraph's first line only reads as text because it follows
          // the definition with nothing between: what it holds would start a
          // block where one begins, but can't interrupt one. Text is written
          // where a block begins and escaped there, but a tag can't be, so it
          // stays where it was -- indented where it would interrupt a
          // paragraph, since only that keeps a tag from doing so
          context.mark_after_definition();
          match paragraph_start(node) {
            Some(tag @ Node::Html(_)) => {
              items.push_signal(Signal::NewLine);
              if starts_html_block(Some(tag)) {
                items.push_sc(sc!("    "));
              }
            }
            _ => items.extend(get_conditional_blank_line(node, context)),
          }
        } else {
          items.extend(get_conditional_blank_line(node, context));
        }
      } else if !matches!(node, Node::HardBreak(_)) {
        match last_node {
          Node::Heading(_)
          | Node::Paragraph(_)
          | Node::CodeBlock(_)
          | Node::FootnoteDefinition(_)
          | Node::PythonMarkdownBlock(_)
          | Node::HorizontalRule(_)
          | Node::List(_)
          | Node::DefinitionList(_)
          | Node::Table(_)
          | Node::MetadataBlock(_)
          | Node::BlockQuote(_) => {
            items.extend(get_conditional_blank_line(node, context));
          }
          // display math is a block of its own only where it is written as one
          Node::DisplayMath(_) if !is_inline_node(node) => {
            items.extend(get_conditional_blank_line(node, context));
          }
          Node::DisplayMath(_)
          | Node::Code(_)
          | Node::SoftBreak(_)
          | Node::TextDecoration(_)
          | Node::FootnoteReference(_)
          | Node::InlineLink(_)
          | Node::ReferenceLink(_)
          | Node::ShortcutLink(_)
          | Node::AutoLink(_)
          | Node::Text(_)
          | Node::Html(_)
          | Node::InlineImage(_)
          | Node::ReferenceImage(_)
          | Node::ShortcutImage(_)
          | Node::InlineMath(_) => {
            let between_range = (last_node.span().end, node.span().start);
            let new_line_count = context.get_new_lines_in_range(between_range.0, between_range.1);

            if new_line_count == 1 {
              // Callout example:
              // > [!NOTE]
              // > Some note.
              if is_callout_node(last_node, context) && !context.is_text_wrap_disabled() {
                items.push_signal(Signal::NewLine); // force a newline
              } else if starts_block_at_line_start(node, context)
                || text_can_be_wrapped_away(context) && node.starts_with_list_word()
              {
                // text that would start a block can't be moved to the start of
                // a line without changing what it means. Neither can a list
                // marker where text is wrapped, since what follows it on the
                // line below can be drawn up beside it
                items.push_space();
              } else if matches!(node, Node::Html(_)) {
                items.push_signal(Signal::NewLine);
              } else if matches!(node, Node::LinkReference(_)) {
                // a definition only follows on the next line after an html
                // block, and written beside it, it would be more of the html
                items.push_signal(Signal::NewLine);
              } else if ends_with_python_markdown_marker(last_node, context) {
                // the marker of one of Python-Markdown's blocks with the text
                // of the next line drawn up beside it could be read as the
                // header of one
                items.push_signal(Signal::NewLine);
              } else if context.drops_break_before(node.span().start) {
                let can_break = matches!(
                  (last_node.last_read_char(), node.first_read_char()),
                  (Some(last), Some(next)) if can_break_between_unspaced_script_chars(last, next)
                );
                items.extend(get_unspaced_script_newline_wrapping(
                  context,
                  sentence_ends_between(last_node, node, context),
                  can_break,
                ));
              } else if keeps_break_between(last_node, node, context) {
                // the nodes can't be written beside each other, but the break
                // between them is left alone all the same rather than written
                // as a space that would be rendered in every browser
                items.push_signal(Signal::NewLine);
              } else {
                items.extend(get_newline_wrapping_based_on_config(
                  context,
                  sentence_ends_between(last_node, node, context),
                ));
              }
            } else if new_line_count > 1 {
              let blank_lines = std::cmp::min(new_line_count - 1, context.configuration.max_blank_lines);
              items.extend(get_blank_lines(context.arena, blank_lines));
            } else {
              let needs_space = if let Node::Html(_) = last_node {
                node.has_preceding_space(context.file_text)
              } else if matches!(last_node, Node::Text(_)) || matches!(node, Node::Text(_)) {
                node.has_preceding_space(context.file_text)
                  || !last_node.ends_with_punctuation(context.file_text)
                    && !node.starts_with_punctuation(context.file_text)
              } else if let Node::FootnoteReference(_) = node {
                false
              } else if let Node::Html(_) = node {
                node.has_preceding_space(context.file_text)
              } else {
                // ex. two images beside each other shouldn't be separated
                node.has_preceding_whitespace(context.file_text)
              };

              if needs_space {
                if drops_break_between(last_node, node, context) {
                  // a space between two characters of a script written without
                  // spaces is rendered, so it's kept as one rather than being
                  // written as the line break that would read as nothing
                  items.push_space();
                } else if starts_block_at_line_start(node, context) || node.starts_with_list_word() {
                  // the node would start a block of its own at the start of a
                  // line, so it has to be kept off one
                  items.push_space();
                } else if ends_with_literal_backslash(last_node) {
                  // the node before can't end a line, where its backslash
                  // would be read as a hard break
                  items.push_space();
                } else if context.is_definition_end(last_node.span().end) {
                  // the line would end where the paragraph's first line reads
                  // as a link reference definition
                  items.push_space();
                } else {
                  items.extend(get_space_or_newline_based_on_config(
                    context,
                    sentence_ends_between(last_node, node, context),
                  ));
                }
              } else if can_break_between_adjacent_unspaced_nodes(last_node, node, context) {
                items.push_signal(Signal::PossibleNewLine);
              }
            }
          }
          Node::LinkReference(_) => {
            if matches!(node, Node::LinkReference(_)) {
              // definitions are kept on their own lines, with whatever blank
              // lines separated them in the file
              let new_line_count = context.get_new_lines_in_range(last_node.span().end, node.span().start);
              let blank_lines = std::cmp::min(new_line_count.saturating_sub(1), context.configuration.max_blank_lines);
              items.extend(get_blank_lines(context.arena, blank_lines));
            } else {
              items.extend(get_conditional_blank_line(node, context));
            }
          }
          // a hard break puts the node at the start of a line, where a tag
          // that starts a block would be read as one. Text there is escaped,
          // but a tag can only be kept from starting a block by indentation,
          // which a line within a paragraph may have any amount of
          Node::HardBreak(_) if starts_html_block(Some(node)) => {
            items.push_sc(sc!("    "));
          }
          Node::SourceFile(_)
          | Node::Item(_)
          | Node::DefinitionListTitle(_)
          | Node::DefinitionListDefinition(_)
          | Node::TaskListMarker(_)
          | Node::HardBreak(_)
          | Node::TableHead(_)
          | Node::TableRow(_)
          | Node::TableCell(_) => {}
        }
      }
    }

    // a hard break after a callout header (ex. `> [!NOTE]` with trailing
    // spaces) would stop it from being recognized as a callout, so only newline
    if matches!(node, Node::HardBreak(_))
      && !context.is_text_wrap_disabled()
      && last_node.map(|n| is_callout_node(n, context)).unwrap_or(false)
    {
      items.push_signal(Signal::NewLine);
      last_node = Some(node);
      continue;
    }

    // a list takes the indentation of whatever follows it for its own content,
    // so what comes next has to be written without any
    if matches!(last_node, Some(Node::List(_) | Node::DefinitionList(_))) {
      context.mark_after_list();
    }
    // a line of dashes directly below a paragraph underlines it into a heading.
    // everywhere but within a list a blank line is written between the two,
    // which leaves nothing for the dashes to underline. An html block beside
    // a task list marker is that paragraph's text to cmark-gfm
    let is_task_list_html = match last_node {
      Some(Node::Paragraph(_)) => Some(false),
      Some(Node::Html(html)) if context.is_task_list_text(html.span.start) => Some(true),
      _ => None,
    };
    if let Some(is_task_list_html) = is_task_list_html {
      if context.is_in_list() && !context.has_leading_blankline(node.span().start) {
        if is_task_list_html {
          context.mark_after_task_list_html();
        } else {
          context.mark_after_paragraph();
        }
      }
    }
    if matches!(node, Node::HardBreak(_)) && last_node.is_some_and(ends_with_bare_url) {
      context.mark_after_bare_url();
    }
    items.extend(generate(node, context));
    last_node = Some(node);

    // check for ignore comment
    if let Node::Html(html) = node {
      let html_text = html.span.text(context.file_text);
      if context.is_ignore_comment(html_text) {
        if let Some(node) = node_iterator.next() {
          let node_span = node.span();
          let between = &context.file_text[html.span.end..node_span.start];
          if matches!(node, Node::HardBreak(_)) {
            // a hard break's span leaves out the line ending that's part of
            // it, so it's written as a break rather than as the text it was
            items.extend(generate(node, context));
          } else if between.contains('\n') {
            items.push_signal(Signal::NewLine);
            if context.has_leading_blankline(node_span.start) {
              items.push_signal(Signal::NewLine);
            }
            // the node's line is written from its start, so that the
            // indentation written before an indented code block is kept
            let line_start = context.file_text[..node_span.start]
              .rfind('\n')
              .map(|index| index + 1)
              .unwrap_or(0);
            items.extend(gen_ignored_text(
              context.file_text[line_start..node_span.end].trim_end_matches(WHITESPACE),
              true,
              context,
            ));
            context.mark_after_ignored_text();
          } else {
            // a node on the comment's line is written right after it as it
            // was, since its line's start holds what's before the comment
            items.extend(gen_ignored_text(
              context.file_text[html.span.end..node_span.end].trim_end_matches(WHITESPACE),
              false,
              context,
            ));
            context.mark_after_ignored_text();
          }
          last_node = Some(node);
        }
      } else if context.is_ignore_start_comment(html_text) {
        let mut end_comment = None;
        let start = html.span().end;
        for node in node_iterator.by_ref() {
          last_node = Some(node);

          if let Node::Html(html) = node {
            let html_text = html.span.text(context.file_text);
            if context.is_ignore_end_comment(html_text) {
              end_comment = Some(html);
              break;
            }
          }
        }

        let end = end_comment
          .map(|c| c.span().start)
          .unwrap_or_else(|| last_node.unwrap().span().end);
        let ignore_text = &context.file_text[start..end];
        if let Some(end_comment) = end_comment {
          items.extend(gen_ignored_text(ignore_text, false, context));
          items.extend(gen_html(end_comment, context));
        } else {
          items.extend(gen_ignored_text(
            ignore_text.trim_end_matches(WHITESPACE),
            false,
            context,
          ));
        }
      }
    }
  }

  return items;

  fn get_conditional_blank_line<'a>(node: &Node<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
    // within a list two blocks may sit on consecutive lines, which is what
    // keeps the list tight. Everywhere else a blank line is what separates them
    let minimum = if context.is_in_list() { 0 } else { 1 };
    get_blank_lines(context.arena, get_blank_lines_above(node, minimum, context))
  }
}

/// Where a backslash goes in the text a paragraph begins with when the
/// paragraph follows a definition, which is the only place a paragraph can
/// begin with text that would start a block of its own where a block begins
/// (ex. a thematic break that its indentation kept from being one).
fn block_start_escape_after_definition(text: &str) -> Option<usize> {
  // an underline is only read as one below text, and there is none above a
  // block start, so it's the text it is there
  let is_underline = text.trim().chars().all(|c| c == '=');
  if is_underline || !starts_block_at_block_start(text) {
    return None;
  }
  line_start_escape(text)
}

/// Whether the node is a paragraph whose first line would start a block of its
/// own where a block begins, which it only doesn't because of where it was
/// written.
fn continues_definition(node: &Node, file_text: &str) -> bool {
  paragraph_start(node).is_some_and(|first| first.starts_block_at_block_start(file_text))
}

/// The node a paragraph begins with.
fn paragraph_start<'a>(node: &'a Node<'a>) -> Option<&'a Node<'a>> {
  match node {
    Node::Paragraph(paragraph) => paragraph.children.first(),
    _ => None,
  }
}

/// Whether the node is a tag that would start an html block at the start of a
/// line within a paragraph, which no backslash can keep it from doing.
fn starts_html_block(node: Option<&Node>) -> bool {
  matches!(node, Some(Node::Html(html)) if !html.is_block && starts_block_in_paragraph(html.text))
}

fn gen_heading<'a>(heading: &Heading<'a>, position: NodePosition, context: &mut Context<'a>) -> PrintItems<'a> {
  // setext headings only apply to level 1 and level 2, and only where the text
  // they underline reads as the paragraph a heading is made of -- an html
  // comment at the start of a line is a block of its own, which nothing can
  // underline. The heading's text begins a block rather than interrupting one,
  // so it's what a block start reads that decides this. Nor can a paragraph be
  // directly above, as it would be underlined along with the heading's text.
  //
  // Beside a task list marker a heading can only be written as setext (see
  // `is_written_beside_task_list_marker`), and its text is the task's, which
  // doesn't begin a block. Its text isn't wrapped there, the same as an atx
  // heading's, since a line of it that ended after what reads as a link
  // destination would be read as a link reference definition.
  //
  // Below an html block beside a task list marker, cmark-gfm reads the html
  // as the text of the task's paragraph, which a setext heading's text goes
  // on from and an atx heading's doesn't, so it's written as the file had it.
  let beside_task_list_marker = position.after_task_list_marker;
  let writes_setext = if beside_task_list_marker {
    true
  } else if position.after_task_list_html {
    heading.style == crate::parser::HeadingStyle::Setext
  } else {
    context.configuration.heading_kind == HeadingKind::Setext
      && !position.after_paragraph
      && !heading
        .children
        .first()
        .is_some_and(|child| child.starts_block_at_block_start(context.file_text) && !is_equals_underline(child))
  };
  if heading.level < 3 && writes_setext {
    let children = if beside_task_list_marker {
      context.with_no_text_wrap(|context| gen_nodes(heading.children, context))
    } else {
      context.with_maybe_no_new_lines(|context| gen_nodes(heading.children, context))
    };
    let (children, cloned_children) = clone_items(children);

    // render the heading text with the actual line width so wrapping is
    // applied, then measure the longest line for the underline width.
    let underline_width = measure_longest_line_width(cloned_children, context.configuration.line_width);

    // an underline with no text above it isn't a heading at all, so an
    // empty heading can only be written as atx
    if underline_width > 0 {
      let mut items = PrintItems::new(context.arena);
      items.extend(children);
      items.push_signal(Signal::NewLine);
      let underline_char = if heading.level == 1 { '=' } else { '-' };
      items.push_str_runtime_width_computed(alloc_repeated(context.arena, underline_char, underline_width));
      return items;
    }

    return gen_atx_heading(heading.level, children);
  }

  // atx headings apply to all levels.
  let escaped = closing_hashes_start(heading);
  let children = context.with_maybe_no_new_lines(|context| {
    context.with_escaped_closing_hashes(escaped, |context| gen_nodes(heading.children, context))
  });
  return gen_atx_heading(heading.level, children);

  /// Where the text an atx heading ends with starts, when it ends with hashes
  /// that would be read as the sequence that closes the heading rather than as
  /// the text they are.
  ///
  /// A closing sequence is a run of hashes at the end of the line with only
  /// spaces after it, and either nothing or a space before it.
  fn closing_hashes_start(heading: &Heading) -> Option<usize> {
    let Node::Text(text) = heading.children.last()? else {
      return None;
    };
    let before = text.text.trim_end_matches('#');
    if before.len() == text.text.len() {
      return None; // it doesn't end with hashes at all
    }
    // hashes written against the text before them are read as part of it,
    // unless there is no text before them for them to be part of
    let is_closing = before.is_empty() || before.ends_with([' ', '\t']);
    is_closing.then_some(text.span.start)
  }
}

/// Whether the node is a line of equals signs, which is only read as an
/// underline below text. There is none above a block start, so there it's the
/// text it is.
fn is_equals_underline(node: &Node) -> bool {
  matches!(node, Node::Text(text) if text.text.trim().chars().all(|c| c == '='))
}

fn gen_atx_heading<'a>(level: u8, children: PrintItems<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(children.arena());
  items.push_sc(match level {
    1 => sc!("#"),
    2 => sc!("##"),
    3 => sc!("###"),
    4 => sc!("####"),
    5 => sc!("#####"),
    _ => sc!("######"),
  });
  // an empty heading is just the number signs, so don't leave a trailing space
  items.push_signal(Signal::SpaceIfNotTrailing);
  items.extend(with_no_new_lines(children));
  items
}

fn gen_paragraph<'a>(paragraph: &Paragraph<'a>, position: NodePosition, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);

  if let Some(marker) = &paragraph.marker {
    items.extend(gen_task_list_marker(marker, !paragraph.children.is_empty(), context));
    if !paragraph.children.is_empty() {
      items.push_space();
    }
  }

  // a paragraph begins where a block does, and a hard break puts what follows
  // it at the start of a line too, so neither can be left to read as the start
  // of a block of its own
  let escapes = paragraph_escapes(paragraph, position, context);
  items.extend(context.with_paragraph_escapes(escapes, |context| {
    gen_task_list_marker_children(paragraph.children, paragraph.marker.as_ref(), context)
  }));
  return items;

  /// What the paragraph has to be written with so that the text it writes at
  /// the start of a line isn't read as the start of a block.
  fn paragraph_escapes(paragraph: &Paragraph, position: NodePosition, context: &Context) -> ParagraphEscapes {
    let file_text = context.file_text;
    let mut block_starts = Vec::new();
    let mut line_starts = LineStarts::default();
    // the first line of a paragraph has nothing above it to be read together
    // with, so less of what it holds is markup than on the lines after it --
    // unless it follows a definition, where it holds whatever its position
    // kept from being a block of its own. Beside a task list marker, which
    // begins the paragraph, it isn't where a line begins, so none of it is
    // (ex. the `1.` of `- [ ] 1. step`). Right below the text of another
    // paragraph, such as a task list marker cmark-gfm reads as text, it's
    // written where that text goes on, so it's escaped as a line within a
    // paragraph is (ex. a `===` that was text would underline it there)
    let mut escape: Option<fn(&str) -> Option<usize>> = if position.after_task_list_marker {
      None
    } else if position.after_paragraph {
      Some(line_start_escape)
    } else if position.after_definition {
      Some(block_start_escape_after_definition)
    } else {
      Some(block_start_escape)
    };
    let mut at_line_start = true;
    for child in paragraph.children {
      if at_line_start {
        line_starts.push(child.span().start);
        if let (Node::Text(text), Some(escape)) = (child, escape) {
          if let Some(position) = line_start_escape_position(text, file_text, escape) {
            block_starts.push(BlockStartEscape {
              text_start: text.span.start,
              position,
              as_character_reference: false,
            });
          } else if context.configuration.python_markdown_blocks {
            block_starts.extend(python_markdown_header_escape(text, file_text));
          }
        }
      }
      at_line_start = matches!(child, Node::HardBreak(_));
      if at_line_start {
        escape = Some(line_start_escape);
      }
    }
    ParagraphEscapes {
      block_starts,
      line_starts,
      definition_ends: definition_ends(paragraph, context),
      end: paragraph.span.end,
    }
  }

  /// Where the spaces sit that a line break written in place of would leave
  /// the paragraph's first line reading as a link reference definition, which
  /// the paragraph only isn't because of the text after the definition on
  /// that line (ex. the space after `/url` in `[name]: /url more`).
  fn definition_ends(paragraph: &Paragraph, context: &Context) -> DefinitionEnds {
    let file_text = context.file_text;
    let (Some(first), Some(last)) = (paragraph.children.first(), paragraph.children.last()) else {
      return DefinitionEnds::default();
    };
    // nothing else can begin a definition, and only where spaces are written
    // as line breaks can one be wrapped into
    let source = &file_text[first.span().start..paragraph.span.end];
    if !breaks_lines_at_spaces(context) || !crate::parser::begins_with_definition_label(source) {
      return DefinitionEnds::default();
    }
    let is_single_line = !paragraph
      .children
      .iter()
      .any(|child| matches!(child, Node::SoftBreak(_) | Node::HardBreak(_)));
    if is_single_line {
      // a paragraph of a single line is read as the file holds it, and only
      // the ends before the end of the line count (see below)
      let line = &file_text[first.span().start..last.span().end];
      return crate::parser::link_reference_definition_ends(line)
        .map(|end| end.filter(|end| *end < line.len()).map(|end| first.span().start + end));
    }
    // the paragraph's lines are read as one, as they are once they're joined
    // to be wrapped again, with each line break read as the space it's
    // written as. `lines` holds where each line's text starts in it, where it
    // ends there, and where it starts in the file
    let mut text = String::new();
    let mut lines: Vec<(usize, usize, usize)> = Vec::new();
    let mut line_end = None;
    for child in paragraph.children {
      match child {
        Node::SoftBreak(_) => {
          text.push(' ');
          line_end = None;
        }
        Node::HardBreak(_) => break,
        _ => {
          // the text between the nodes of a line is copied along with them
          let start = match line_end {
            Some(end) => end,
            None => {
              lines.push((text.len(), text.len(), child.span().start));
              child.span().start
            }
          };
          text.push_str(&file_text[start..child.span().end]);
          lines.last_mut().unwrap().1 = text.len();
          line_end = Some(child.span().end);
        }
      }
    }
    crate::parser::link_reference_definition_ends(&text).map(|end| {
      // where a line of the file ends, the definition would have been read
      // as one already, so only the ends within a line's text count
      let end = end?;
      let (text_start, _, file_start) = lines.iter().find(|(start, stop, _)| (*start..*stop).contains(&end))?;
      Some(file_start + end - text_start)
    })
  }

  /// How to escape text written at the start of a line that would be read as
  /// the header of one of Python-Markdown's blocks, which it only isn't where
  /// it was written because it was indented (ex. ` !!! note`).
  fn python_markdown_header_escape(text: &Text, file_text: &str) -> Option<BlockStartEscape> {
    let rest = &file_text[text.span.start..];
    let line = &rest[..rest.find(['\n', '\r']).unwrap_or(rest.len())];
    if !is_python_markdown_block_header(line) {
      return None;
    }
    // Python-Markdown takes a backslash before `!`, but before `?` or `=` the
    // backslash would be written out as text, so those are written as the
    // character references that render as them
    Some(BlockStartEscape {
      text_start: text.span.start,
      position: 0,
      as_character_reference: !line.starts_with('!'),
    })
  }

  /// Where the text written at the start of a line has to be escaped, reading
  /// it together with whatever follows it on that line -- a `*` with a
  /// decoration written right after it isn't the list marker it would be on
  /// its own.
  fn line_start_escape_position(text: &Text, file_text: &str, escape: fn(&str) -> Option<usize>) -> Option<usize> {
    let following = file_text[text.span.end..].chars().next().filter(|c| !c.is_whitespace());
    match following {
      None => escape(text.text),
      // the position is within the text, since what makes it markup is the
      // character that begins it or, for an ordered list, ends its marker
      Some(following) => escape(&format!("{}{}", text.text, following)),
    }
  }
}

fn gen_block_quote<'a>(block_quote: &BlockQuote<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let content_start = block_quote.children.first().map(|child| child.span().start);
  context.mark_in_block_quotes(content_start, |context, base_indents| {
    let mut items = PrintItems::new(context.arena);

    // add a > for any string that is on the start of a line
    // Note: This is extremely hacky
    let mut indent_level = 0;
    // the opening `>` cannot rely on being at the start of a line, because a block
    // quote may begin mid-line -- for example directly after a list item marker.
    let mut needs_opening_marker = true;
    let children = gen_nodes(block_quote.children, context);
    for print_item in get_content_print_items(children, context) {
      // a tab begins a line just as text does, so the markers belong before
      // either of them
      let is_content = matches!(&print_item, PrintItem::String(_) | PrintItem::Signal(Signal::Tab));
      // avoid inserting space in nested block quote markers (`> > foo`).
      let needs_space = !matches!(&print_item, PrintItem::String(text) if text.text == ">");
      if is_content {
        if needs_opening_marker {
          // at the beginning of a block quote, '>' is necessary
          // even if it is not at the start of a line i.e. the start of a list item.
          needs_opening_marker = false;
          items.push_optional_path(context.get_memoized_rc_path(MemoizedRcPathKind::FinishIndent(indent_level)));
          items.push_sc(sc!(">"));
          if needs_space {
            items.push_space();
          }
          items
            .push_optional_path(context.get_memoized_rc_path(MemoizedRcPathKind::StartWithSingleIndent(indent_level)));
        } else {
          items.push_condition(if_true(
            "angleBracketIfStartOfLine",
            condition_resolvers::is_start_of_line(),
            gen_block_quote_markers(
              base_indents,
              indent_level,
              MarkersTrailing::Text { space: needs_space },
              context,
            ),
          ));
        }
        items.push_item(print_item);
        continue;
      }

      match print_item {
        PrintItem::Signal(Signal::NewLine) => {
          needs_opening_marker = false;
          items.push_condition(if_true(
            "angleBracketIfStartOfLine",
            condition_resolvers::is_start_of_line(),
            gen_block_quote_markers(base_indents, indent_level, MarkersTrailing::BlankLine, context),
          ));
          items.push_signal(Signal::NewLine);
        }
        PrintItem::Signal(Signal::StartIndent | Signal::QueueStartIndent) => {
          indent_level += 1;
          items.push_item(print_item)
        }
        PrintItem::Signal(Signal::FinishIndent) => {
          indent_level -= 1;
          items.push_item(print_item)
        }
        // a nested block quote's markers indent from within a path of their
        // own, which counts towards the indentation the markers here go before
        PrintItem::RcPath(path) => {
          if let Some(delta) = context.memoized_path_indent_delta(path) {
            indent_level = indent_level.saturating_add_signed(delta);
          }
          items.push_item(print_item)
        }
        _ => items.push_item(print_item),
      }
    }

    // an empty block quote generates no print items, so there is nothing above to
    // hang the marker off of. emit it here rather than dropping the block quote.
    if needs_opening_marker {
      items.push_sc(sc!(">"));
    }

    items
  })
}

/// Gets the print items of a block quote's content, stepping into the paths
/// that hold generated content so the markers can be added to the lines within
/// them (ex. the text of a link, which is shared in a path in order to measure
/// it). The paths holding the markers of a nested block quote are left alone,
/// since the indentation they contain isn't the content's.
fn get_content_print_items<'a>(items: PrintItems<'a>, context: &Context<'a>) -> BumpVec<'a, PrintItem<'a>> {
  let mut result = BumpVec::new_in(context.arena.bump());
  let mut iterators = BumpVec::new_in(context.arena.bump());
  iterators.push(items.iter());

  while let Some(mut iterator) = iterators.pop() {
    while let Some(print_item) = iterator.next() {
      match print_item {
        PrintItem::RcPath(path) if !context.is_memoized_rc_path(path) => {
          iterators.push(iterator);
          iterators.push(PrintItemsIterator::new(path));
          break;
        }
        _ => result.push(print_item),
      }
    }
  }

  result
}

enum MarkersTrailing {
  /// Text follows the markers on the same line.
  Text { space: bool },
  /// Nothing follows the markers on the line.
  BlankLine,
}

/// Generates the `>` markers that prefix a line within a block quote, keeping the
/// indentation that occurs between the block quote levels (ex. `> - > text`, where
/// a list within the outer block quote indents the inner block quote).
fn gen_block_quote_markers<'a>(
  base_indents: &[u32],
  inner_indent_level: u32,
  trailing: MarkersTrailing,
  context: &mut Context<'a>,
) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  let outermost_indent = *base_indents.first().unwrap();
  let current_indent = *base_indents.last().unwrap() + inner_indent_level;

  // go back to where the outermost marker belongs, then write each
  // marker at the indentation its block quote started at
  items.push_optional_path(
    context.get_memoized_rc_path(MemoizedRcPathKind::FinishIndent(current_indent - outermost_indent)),
  );
  let mut written_indent = outermost_indent;
  for base_indent in base_indents {
    if *base_indent > written_indent {
      items.push_space();
      items.push_optional_path(
        context.get_memoized_rc_path(MemoizedRcPathKind::StartWithSingleIndent(base_indent - written_indent)),
      );
      written_indent = *base_indent;
    }
    items.push_sc(sc!(">"));
  }

  let remaining_indent = current_indent - written_indent;
  match trailing {
    MarkersTrailing::Text { space } => {
      if space {
        items.push_space();
      }
      items
        .push_optional_path(context.get_memoized_rc_path(MemoizedRcPathKind::StartWithSingleIndent(remaining_indent)));
    }
    MarkersTrailing::BlankLine => {
      items.push_optional_path(context.get_memoized_rc_path(MemoizedRcPathKind::StartIndent(remaining_indent)));
    }
  }

  items
}

fn gen_code_block<'a>(code_block: &CodeBlock<'a>, position: NodePosition, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  let code_text = get_code_text(code_block, context);
  let code_text = if code_block.is_fenced() && context.configuration.code_block_preserve_blank_lines {
    code_text
  } else {
    code_text.trim_end_matches(WHITESPACE)
  };
  // the indentation the formatter wrote the content holding indented code
  // with isn't the code's own
  let code_text = if code_block.is_fenced() || position.marker.is_some() {
    code_text
  } else {
    context.alloc_cow_str(utils::strip_line_indents(
      code_text,
      context.content_pad(code_block.span.start),
    ))
  };
  let code_text = if context.configuration.code_block_preserve_indentation {
    code_text
  } else {
    context.alloc_cow_str(utils::unindent(code_text))
  };
  // a backtick fence's info string can't hold a backtick, so a tag with one in
  // it has to be fenced with tildes
  let fence_char = match (context.configuration.code_block_fence, code_block.tag()) {
    (CodeBlockFence::Tildes, _) => '~',
    (CodeBlockFence::Backticks, Some(tag)) if tag.contains('`') => '~',
    (CodeBlockFence::Backticks, _) => '`',
  };
  let fence_text = alloc_repeated(context.arena, fence_char, get_fence_count(code_text, fence_char));
  // an indented code block can only be written with indentation where nothing
  // above it would take that indentation for its own content, and where the
  // indentation of the lines after the first can match the first line's
  let lines_up = position.marker.is_none_or(|marker| marker.lines_up);
  let is_fenced = code_block.is_fenced() || position.after_list || !lines_up;
  let indent_level = if is_fenced { 0 } else { 4 };

  // header
  if is_fenced {
    items.push_str_runtime_width_computed(fence_text);
    if let Some(tag) = code_block.tag() {
      // an info string that starts with the fence character would otherwise
      // read as more of the fence
      if tag.starts_with(fence_char) {
        items.push_space();
      }
      // the info string may hold a tab, which the printer measures itself
      items.extend(gen_text_with_tabs(context.arena, tag));
    }
    items.push_signal(Signal::NewLine);
  }

  // body
  if !is_fenced && position.marker.is_some() {
    // the item's marker took the place of the first line's indentation, which
    // the printer only writes out for the lines after it
    items.push_sc(sc!("    "));
  }
  if !code_text.is_empty() {
    items.extend(gen_code_lines(context.arena, code_text));
  }

  // footer
  if is_fenced {
    if !code_text.is_empty() {
      items.push_signal(Signal::NewLine);
    }
    items.push_str_runtime_width_computed(fence_text);
  }

  return with_indent_times(items, indent_level);

  fn get_code_text<'a>(code_block: &CodeBlock<'a>, context: &mut Context<'a>) -> &'a str {
    let code = code_block.code;
    let code = if code_block.is_fenced() && context.configuration.code_block_preserve_blank_lines {
      let code = code.strip_suffix('\n').unwrap_or(code);
      code.strip_suffix('\r').unwrap_or(code)
    } else {
      if code.trim_matches(WHITESPACE).is_empty() {
        return "";
      }
      let start_pos = get_code_block_start_pos(code);
      code[start_pos..].trim_end_matches(WHITESPACE)
    };
    if !context.configuration.code_block_skip_format && context.is_in_code_block_range(code_block.span) {
      if let Some(tag) = code_block.tag() {
        // allow situations like ```rust,ignore
        let tag = &tag[..tag.find([' ', ',']).unwrap_or(tag.len())];
        match context.format_text(tag, code) {
          Ok(Some(text)) => {
            // Formatters produce a string with a trailing newline, which must be removed.
            let text = text.strip_suffix("\n").unwrap_or(&text);
            return context.alloc_str(text.strip_suffix("\r").unwrap_or(text));
          }
          Ok(None) => {}
          // code the plugin can't format is left as it was written, unless the
          // configuration says an error it runs into should fail the file
          Err(err) => {
            if context.configuration.code_block_raise_syntax_errors {
              context.mark_code_block_error(code_block.span.start, err);
            }
          }
        }
      }
    }
    code
  }

  fn get_code_block_start_pos(text: &str) -> usize {
    let mut start_pos = 0;
    for (i, c) in text.char_indices() {
      if c == '\n' {
        start_pos = i + 1;
      } else if !WHITESPACE.contains(&c) {
        break;
      }
    }
    start_pos
  }

  /// How long the fence has to be to hold the code, which is longer than any
  /// run of the fence character within it.
  fn get_fence_count(text: &str, fence_char: char) -> usize {
    // the fence character is ascii, so it's never a byte of another character,
    // and the text between its runs is skipped over in one go
    let bytes = text.as_bytes();
    let mut max_count = 0;
    let mut index = 0;
    while let Some(offset) = text[index..].find(fence_char) {
      let start = index + offset;
      let mut end = start + 1;
      while bytes.get(end) == Some(&bytes[start]) {
        end += 1;
      }
      max_count = std::cmp::max(end - start, max_count);
      index = end;
    }
    std::cmp::max(2, max_count) + 1
  }
}

/// Writes out the lines of a code block's text as they are, which is what
/// [`ir_helpers::gen_from_string`] does, without going through each line for
/// tabs when the text has none.
fn gen_code_lines<'a>(arena: &'a Arena, text: &'a str) -> PrintItems<'a> {
  if text.contains('\t') {
    return ir_helpers::gen_from_string(arena, text);
  }
  let mut items = PrintItems::new(arena);
  for (index, line) in text.lines().enumerate() {
    if index > 0 {
      items.push_signal(Signal::NewLine);
    }
    if !line.is_empty() {
      items.push_str_runtime_width_computed(line);
    }
  }
  if text.ends_with('\n') {
    items.push_signal(Signal::NewLine);
  }
  items
}

fn gen_code<'a>(code: &Code<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  // a code span holds its text as it is, so the only choice here is how to
  // write the delimiters so that the text is read back out of them
  let text = code.code;
  let text_runs = context
    .delimiter_runs()
    .map(|runs| runs.backticks.as_slice())
    .unwrap_or_default();
  let backticks = get_backtick_count(text, text_runs);
  // a reader takes one space off each end of a span that has one at both, and
  // a backtick written against the delimiter would make the delimiter longer.
  // A space on each end handles either: the reader takes it straight back off
  let is_padded = text.starts_with([' ', '\n', '\r'])
    && text.ends_with([' ', '\n', '\r'])
    && !text.trim_matches([' ', '\n', '\r']).is_empty();
  let separator = if text.starts_with('`') || text.ends_with('`') || is_padded {
    " "
  } else {
    ""
  };

  // only the text is run through the text builder so that the backticks
  // always stay attached to it when the text is wrapped
  let mut items = PrintItems::new(context.arena);
  push_code_delimiter(&mut items, backticks, separator, true);
  // a line break within the span could also end the paragraph's first line
  // where it reads as a link reference definition
  if context.configuration.wrap_code_spans && !context.has_definition_end_within(code.span) {
    items.extend(gen_code_str(text, context));
  } else {
    // the span is never broken to fit the line width, which leaves the text
    // around it to be broken before or after it instead
    items.extend(context.with_no_text_wrap(|context| gen_code_str(text, context)));
  }
  push_code_delimiter(&mut items, backticks, separator, false);
  return items;

  /// A code span ends at the first run of backticks with the same length as
  /// the one that opened it, so the delimiter must be a length that doesn't
  /// appear in the text -- nor in the text of the block around the span, since
  /// a run written there before the span would be paired with its delimiter
  /// instead.
  fn get_backtick_count(text: &str, block_runs: &[usize]) -> usize {
    let mut text_counts = Vec::new();
    let mut current_count = 0;
    for c in text.chars() {
      if c == '`' {
        current_count += 1;
      } else {
        if current_count > 0 {
          text_counts.push(current_count);
        }
        current_count = 0;
      }
    }
    if current_count > 0 {
      text_counts.push(current_count);
    }

    let mut count = 1;
    while text_counts.contains(&count) || block_runs.contains(&count) {
      count += 1;
    }
    count
  }
}

/// Generates the text of a code span.
///
/// This can't use `gen_str` because a code span renders its content verbatim
/// apart from line endings, which render as a single space. So a run of a
/// single space or line ending is a place the text may be wrapped, but any
/// longer run of whitespace has to be kept at its original width.
fn gen_code_str<'a>(text: &'a str, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut builder = CodeTextBuilder::new(text, context);
  let mut chars = text.char_indices().peekable();

  while let Some((index, c)) = chars.next() {
    if c != ' ' && c != '\n' {
      builder.add_char(index, c);
      continue;
    }

    let mut whitespace_count = 1;
    while chars.peek().is_some_and(|(_, c)| *c == ' ' || *c == '\n') {
      whitespace_count += 1;
      chars.next();
    }

    // whitespace is only somewhere the span can be broken when there is a word
    // on either side of it -- the space a span opens with is text of its own
    if whitespace_count == 1 && chars.peek().is_some() && !builder.is_leading() {
      builder.end_word(c == '\n');
    } else {
      builder.add_spaces(index, whitespace_count);
    }
  }

  return builder.build();

  struct CodeTextBuilder<'t, 'a> {
    items: PrintItems<'a>,
    /// The span's text, which the word being written is read together with the
    /// rest of in order to work out what a line would begin with.
    text: &'a str,
    /// Where the word being gathered runs from and to. It is a slice of
    /// `text`, apart from the line endings within it that are written as the
    /// spaces they render as.
    word: Option<(usize, usize)>,
    /// Whether the whitespace that ran up to the word being gathered was a line
    /// ending that the configuration keeps where it was written.
    after_maintained_newline: bool,
    context: &'t Context<'a>,
  }

  impl<'t, 'a> CodeTextBuilder<'t, 'a> {
    pub fn new(text: &'a str, context: &'t Context<'a>) -> CodeTextBuilder<'t, 'a> {
      CodeTextBuilder {
        items: PrintItems::new(context.arena),
        text,
        word: None,
        after_maintained_newline: false,
        context,
      }
    }

    pub fn build(mut self) -> PrintItems<'a> {
      self.flush_word();
      self.items
    }

    pub fn add_char(&mut self, index: usize, character: char) {
      self.extend_word(index, character.len_utf8());
    }

    /// Adds whitespace the span can't be broken at, keeping its width because a
    /// line ending renders as a space.
    pub fn add_spaces(&mut self, index: usize, count: usize) {
      // a space and a line ending are one byte each, so the run is as many
      // bytes long as it has characters
      self.extend_word(index, count);
    }

    /// Ends the word at whitespace the span can be broken at, which
    /// `is_newline` says was written as a line ending.
    pub fn end_word(&mut self, is_newline: bool) {
      self.flush_word();
      self.after_maintained_newline = is_newline && self.context.configuration.text_wrap.keeps_line_breaks();
    }

    /// Whether nothing has been written yet, where the whitespace that follows
    /// is text the span opens with rather than somewhere it can be broken.
    pub fn is_leading(&self) -> bool {
      self.word.is_none() && self.items.is_empty()
    }

    fn extend_word(&mut self, index: usize, len: usize) {
      match self.word.as_mut() {
        Some((_, end)) => *end = index + len,
        None => self.word = Some((index, index + len)),
      }
    }

    fn flush_word(&mut self) {
      let Some((start, end)) = self.word.take() else {
        return;
      };
      let word = self.context.alloc_cow_str(word_text(self.text, start, end));
      if !self.items.is_empty() {
        self.items.extend(self.space_items(start, word));
      }
      self.items.push_str_runtime_width_computed(word);
    }

    /// What to write in place of the whitespace that ran up to the word.
    fn space_items(&self, word_start: usize, word: &str) -> PrintItems<'a> {
      // the words the span goes on with count as well as this one, since a
      // block can be written as several of them (ex. a table's delimiter row)
      let following_text = &self.text[word_start..];
      if utils::wrapping_word_starts_block(word, following_text, text_can_be_wrapped_away(self.context))
        || starts_python_markdown_block_at_line_start(word, self.context)
      {
        return space(self.context.arena);
      }
      if self.after_maintained_newline {
        return Signal::NewLine.into_print_items(self.context.arena);
      }
      get_space_or_newline_based_on_config(self.context, false)
    }
  }
}

/// The text of a code span's word, which is written as it stands apart from
/// the line endings within it, each of which renders as the space it becomes.
fn word_text<'a>(text: &'a str, start: usize, end: usize) -> Cow<'a, str> {
  let word = &text[start..end];
  match word.contains('\n') {
    true => Cow::Owned(word.replace('\n', " ")),
    false => Cow::Borrowed(word),
  }
}

/// Writes the backticks a code span is delimited by, along with the space that
/// holds them off its text where one is needed.
fn push_code_delimiter<'a>(items: &mut PrintItems<'a>, backticks: usize, separator: &str, leading: bool) {
  // almost every span is written with a single backtick and nothing between it
  // and the text, which is worth not building a string for
  let known = match (backticks, separator, leading) {
    (1, "", _) => Some(sc!("`")),
    (2, "", _) => Some(sc!("``")),
    (3, "", _) => Some(sc!("```")),
    (1, " ", true) => Some(sc!("` ")),
    (1, " ", false) => Some(sc!(" `")),
    _ => None,
  };
  match known {
    Some(text) => items.push_sc(text),
    None => {
      let mut text = bumpalo::collections::String::with_capacity_in(backticks + separator.len(), items.arena().bump());
      if !leading {
        text.push_str(separator);
      }
      for _ in 0..backticks {
        text.push('`');
      }
      if leading {
        text.push_str(separator);
      }
      items.push_str_runtime_width_computed(text.into_bump_str());
    }
  }
}

fn gen_text<'a>(text: &Text<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  // a backslash at the end of a line is a hard break, and one before the
  // whitespace that ends a line is the text it is -- so the latter is escaped,
  // since that whitespace isn't written back out
  let (text_str, text_start, spaces_start) = if ends_line_with_literal_backslash(text, context) {
    let escaped_end = bumpalo::format!(in context.arena.bump(), "{}\\", text.text);
    // the text is still what the file holds up to the backslash added to its end
    (escaped_end.into_bump_str(), None, Some(text.span.start))
  } else {
    (text.text, Some(text.span.start), Some(text.span.start))
  };
  if let Some(escape) = context.block_start_escape_at(text.span.start) {
    let position = escape.position;
    let escaped = if escape.as_character_reference {
      let character = text_str[position..].chars().next().unwrap();
      bumpalo::format!(
        in context.arena.bump(),
        "{}&#{};{}",
        &text_str[..position],
        character as u32,
        &text_str[position + character.len_utf8()..]
      )
    } else {
      bumpalo::format!(in context.arena.bump(), "{}\\{}", &text_str[..position], &text_str[position..])
    };
    return gen_str(escaped.into_bump_str(), None, None, context);
  }
  if context.is_escaping_closing_hashes(text.span.start) {
    // the hashes are escaped where they start, which is enough to keep the
    // rest of the run from being read as a closing sequence of its own
    let hashes = text.text.len() - text.text.trim_end_matches('#').len();
    let escaped = bumpalo::format!(
      in context.arena.bump(),
      "{}\\{}",
      &text.text[..text.text.len() - hashes],
      &text.text[text.text.len() - hashes..]
    );
    return gen_str(escaped.into_bump_str(), None, None, context);
  }
  gen_str(text_str, text_start, spaces_start, context)
}

/// Whether the text ends with a literal backslash written before the
/// whitespace that ends its line, within the block being written.
///
/// That whitespace isn't written back out, and a backslash that ends a line
/// is read as a hard break rather than as the text it was.
fn ends_line_with_literal_backslash(text: &Text, context: &Context) -> bool {
  if last_unescaped_char(text.text) != Some('\\') {
    return false;
  }
  let after = &context.file_text[text.span.end..];
  let line_end = text.span.end + (after.len() - after.trim_start_matches([' ', '\t']).len());
  context.file_text[line_end..].starts_with(['\n', '\r']) && context.is_within_block(line_end)
}

/// Whether the node is text that ends with a literal backslash, which can't be
/// written at the end of a line without being read as a hard break.
fn ends_with_literal_backslash(node: &Node) -> bool {
  matches!(node, Node::Text(text) if last_unescaped_char(text.text) == Some('\\'))
}

/// Whether the node is a callout header (ex. `[!NOTE]`), which is only
/// recognized as one when it's the very first thing in a block quote.
fn is_callout_node(node: &Node, context: &Context) -> bool {
  match node {
    Node::Text(text) => context.is_block_quote_content_start(text.span.start) && is_callout_text(text.text),
    _ => false,
  }
}

fn is_callout_text(text: &str) -> bool {
  // ex. [!NOTE]
  let Some(kind) = text.strip_prefix("[!").and_then(|text| text.strip_suffix("]")) else {
    return false;
  };
  !kind.is_empty() && kind.chars().all(|c| c.is_ascii_uppercase())
}

/// Writes out text as the words it wraps at.
///
/// `text_start` is where the text was read from, which lets a word be looked at
/// together with what follows it in the file rather than only what follows it
/// in this node. It's left out where the text isn't what the file holds (ex.
/// where a character has been escaped).
///
/// `spaces_start` is where the text's spaces are counted from in the file,
/// which is known even where `text_start` isn't when only the end of the text
/// was changed (ex. where a literal backslash ends it).
fn gen_str<'a>(
  text: &'a str,
  text_start: Option<usize>,
  spaces_start: Option<usize>,
  context: &mut Context<'a>,
) -> PrintItems<'a> {
  // the whitespace after the marker of one of Python-Markdown's blocks is only
  // kept as it was by the words being looked at one at a time
  let keeps_marker_spacing = context.configuration.python_markdown_blocks && has_widely_spaced_marker(text);
  if !breaks_lines_at_spaces(context) && !keeps_marker_spacing {
    // every space is written as a space, so the words are written as one
    // string rather than looked at one at a time
    let text = join_words(text, context.arena.bump());
    if text.is_empty() {
      return PrintItems::new(context.arena);
    }
    return gen_text_with_tabs(context.arena, text);
  }

  let mut text_builder = TextBuilder::new(text, text_start, spaces_start, context);

  // a line break within a block reaches the formatter as a soft break of its
  // own, so a space is the only whitespace that separates the words here
  let mut word_start = 0;
  for space in memchr::memchr_iter(b' ', text.as_bytes()) {
    if space > word_start {
      text_builder.current_word = Some((word_start, space));
    }
    text_builder.flush_current_word();
    word_start = space + 1;
  }
  if word_start < text.len() {
    text_builder.current_word = Some((word_start, text.len()));
  }

  return text_builder.build();

  struct TextBuilder<'t, 'a> {
    items: PrintItems<'a>,
    /// The text being written, which the words are read back out of in order
    /// to work out what a line would begin with.
    text: &'a str,
    /// Where the text was read from, which a word is looked at from so that
    /// what follows it in the file counts as well as what follows it here.
    text_start: Option<usize>,
    /// Where the text's spaces are in the file counted from.
    spaces_start: Option<usize>,
    /// How far the words the text begins with run, where they would start a
    /// block of their own on a line by themselves. Nothing before the end of
    /// them can be written as a line break, since the text after them can be
    /// wrapped away and leave them there alone.
    leading_block_words_end: usize,
    /// Where the last word written began, which says whether it belongs to
    /// those leading words.
    last_word_start: usize,
    /// Where the last word written ended.
    last_word_end: usize,
    /// The last character written, which decides how the space that follows it
    /// reads.
    last_char: Option<char>,
    /// Whether the last word written ends with a literal backslash, which a
    /// line can't end with without it being read as a hard break.
    last_word_ends_with_backslash: bool,
    /// Where the word being read runs from and to.
    current_word: Option<(usize, usize)>,
    /// Whether each word is written as one string, which is when the text has
    /// no tab for the printer to measure and no line break is written within a
    /// word. This is checked once for the text rather than for each word.
    writes_words_as_they_are: bool,
    context: &'t Context<'a>,
  }

  impl<'t, 'a> TextBuilder<'t, 'a> {
    pub fn new(
      text: &'a str,
      text_start: Option<usize>,
      spaces_start: Option<usize>,
      context: &'t Context<'a>,
    ) -> TextBuilder<'t, 'a> {
      TextBuilder {
        items: PrintItems::new(context.arena),
        text,
        text_start,
        spaces_start,
        leading_block_words_end: utils::leading_block_words_end(text).unwrap_or(0),
        last_word_start: 0,
        last_word_end: 0,
        last_char: None,
        last_word_ends_with_backslash: false,
        current_word: None,
        writes_words_as_they_are: !context.configuration.wrap_unspaced_scripts && !has_tab(text),
        context,
      }
    }

    pub fn build(mut self) -> PrintItems<'a> {
      self.flush_current_word();
      self.items
    }

    fn flush_current_word(&mut self) {
      if let Some((start, end)) = self.current_word.take() {
        let current_word = &self.text[start..end];
        if !self.items.is_empty() {
          self.items.extend(self.space_items(start, current_word));
        }

        self.last_word_start = start;
        self.last_word_end = end;
        self.last_char = current_word.chars().next_back();
        self.last_word_ends_with_backslash = last_unescaped_char(current_word) == Some('\\');
        if self.writes_words_as_they_are {
          self.items.push_str_runtime_width_computed(current_word);
        } else {
          self
            .items
            .extend(gen_word_with_unspaced_script_breaks(current_word, self.context));
        }
      }
    }

    /// What to write in place of the space that ran up to the next word.
    fn space_items(&self, next_word_start: usize, next_word: &str) -> PrintItems<'a> {
      if self.context.configuration.python_markdown_blocks
        && is_python_markdown_marker(&self.text[self.last_word_start..self.last_word_end])
      {
        // more than a single space after the marker of one of Python-Markdown's
        // blocks keeps the line from being read as its header, so the
        // whitespace is written as it was
        let whitespace = &self.text[self.last_word_end..next_word_start];
        if whitespace != " " && !whitespace.contains(['\n', '\r']) {
          return gen_text_with_tabs(self.context.arena, whitespace);
        }
      }
      if self.last_word_ends_with_backslash {
        // the word before this one can't end a line, where its backslash
        // would be read as a hard break
        return space(self.context.arena);
      }
      if matches!(self.spaces_start, Some(start) if self.context.is_definition_end(start + self.last_word_end)) {
        // the line would end where the paragraph's first line reads as a link
        // reference definition
        return space(self.context.arena);
      }
      if self.last_word_start < self.leading_block_words_end && self.is_at_line_start() {
        // the word before this one is one of the leading words, which have to
        // be kept off a line of their own
        return space(self.context.arena);
      }
      let line_text = &self.text[next_word_start..];
      // the words the line begins with can run on past the end of this node,
      // since a line break within a block is written as a break of its own
      let following_text = match self.text_start {
        Some(start) => self.context.text_from(start + next_word_start, start + self.text.len()),
        None => line_text,
      };
      if utils::wrapping_word_starts_block(line_text, following_text, text_can_be_wrapped_away(self.context))
        || starts_python_markdown_block_at_line_start(line_text, self.context)
      {
        // the text would start a block of its own at the start of a line, so
        // it has to be kept off one
        return space(self.context.arena);
      }
      if self.is_between_unspaced_scripts(next_word) {
        // a space between two characters of a script written without spaces is
        // rendered, so it's kept as one rather than being written as the line
        // break that would read as nothing
        return space(self.context.arena);
      }
      get_space_or_newline_based_on_config(self.context, self.sentence_ends_before(next_word_start, next_word))
    }

    /// Whether a sentence ends at the space that ran up to the next word,
    /// which is where a line break is written when text is wrapped by
    /// sentence.
    fn sentence_ends_before(&self, next_word_start: usize, next_word: &str) -> bool {
      self.context.configuration.text_wrap == TextWrap::Sentence
        && utils::ends_sentence(&self.text[..next_word_start])
        && utils::starts_sentence(next_word)
    }

    /// Whether the text was written at the start of a line, which is where a
    /// line break can't have been written before the words it begins with.
    fn is_at_line_start(&self) -> bool {
      matches!(self.text_start, Some(start) if self.context.is_line_start(start))
    }

    /// Whether the space sits between two characters of a script written
    /// without spaces between its words.
    fn is_between_unspaced_scripts(&self, next_word: &str) -> bool {
      matches!((self.last_char, next_word.chars().next()),
        (Some(last), Some(next)) if utils::is_unspaced_script(last) && utils::is_unspaced_script(next))
    }
  }
}

fn gen_text_decoration<'a>(text: &TextDecoration<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  let decoration_text = match decoration_delimiter(text, context.enclosing_decoration(), context) {
    "*" => sc!("*"),
    "_" => sc!("_"),
    "**" => sc!("**"),
    "__" => sc!("__"),
    "~" => sc!("~"),
    _ => sc!("~~"),
  };

  items.push_sc(decoration_text);
  let content = content_span(text.children);
  items.extend(context.with_enclosing_decoration(content, |context| gen_nodes(text.children, context)));
  items.push_sc(decoration_text);

  items
}

/// The delimiter a text decoration is written with.
///
/// The configured character is used unless the content it wraps begins or ends
/// with that character, where the two would run together into a longer
/// delimiter that means something else (ex. `_` around `_foo_` reads as
/// strong), or unless it's an underscore and the content ends with the domain
/// of a bare url, which GitHub's autolinks would read the underscore into.
fn decoration_delimiter(decoration: &TextDecoration, parent_content: Option<Span>, context: &Context) -> &'static str {
  // the text of a reference link is the name it's matched by, so the
  // decorations within it are written with the characters they were written
  // with rather than the configured ones
  if context.is_preserving_decorations() {
    return written_delimiter(decoration, context);
  }
  // what this one is written with is read off the ones nested in it, so working
  // it out again for each of them would take twice as long at every level
  return context.decoration_delimiter(decoration.span.start, || resolve(decoration, parent_content, context));

  fn resolve(decoration: &TextDecoration, parent_content: Option<Span>, context: &Context) -> &'static str {
    let (asterisks, underscores, prefers_underscores) = match decoration.kind {
      TextDecorationKind::Emphasis => (
        "*",
        "_",
        context.configuration.emphasis_kind == EmphasisKind::Underscores,
      ),
      TextDecorationKind::Strong => ("**", "__", context.configuration.strong_kind == StrongKind::Underscores),
      TextDecorationKind::Strikethrough => return "~~",
    };
    // an underscore isn't read as a delimiter at all within a word, so only
    // asterisks will do there
    let outside = surroundings(decoration, parent_content, context);
    let within_word = is_word(outside.before) || is_word(outside.after);
    let prefers_underscores = prefers_underscores && !within_word;
    let (preferred, other) = if prefers_underscores {
      (underscores, asterisks)
    } else {
      (asterisks, underscores)
    };

    let written = written_delimiter(decoration, context);
    let beside = Beside::of(decoration, outside, context);

    // the delimiter of a decoration written directly against this one is read by
    // what sits beside it, so changing this one's character would change theirs.
    // What the file already had parsed as this decoration, so it is safe.
    if beside.decoration {
      return written;
    }

    for candidate in [preferred, other] {
      if candidate != written && !beside.allows(candidate, written, decoration, context) {
        continue;
      }
      // the other character is only there to keep the delimiters apart, so it's
      // of no use where it would share a run with them as well
      let may_share_run = candidate == preferred && !is_whole_content(decoration, parent_content, context);
      if delimits(decoration, candidate, outside, context) && !collides(decoration, candidate, may_share_run, context) {
        return candidate;
      }
    }
    // neither character can be written without running into the content, so keep
    // the one the file had
    written
  }

  /// What is written directly against the decoration on either side, as far as
  /// the choice of its delimiter is concerned.
  struct Beside {
    /// Whether another decoration is written directly against this one.
    decoration: bool,
    /// The delimiter characters of the text written directly against this one,
    /// where there is such text.
    text: [Option<char>; 2],
    /// Whether the text written against either side is part of the run of
    /// characters the decoration's delimiter was read out of -- a run that was
    /// longer than the delimiter, which left the rest of it behind as text.
    leftover: bool,
  }

  impl Beside {
    fn of(decoration: &TextDecoration, outside: Surroundings, context: &Context) -> Beside {
      let span = decoration.span;
      let written = written_delimiter(decoration, context).chars().next();
      let Some(runs) = context.delimiter_runs() else {
        // without the runs of the block, a delimiter character beside the
        // decoration can't be told apart from another decoration
        return Beside {
          decoration: is_delimiter(outside.before) || is_delimiter(outside.after),
          text: [None, None],
          leftover: false,
        };
      };
      let sides = [
        (
          outside.before,
          runs.has_decoration_ending_at(span.start),
          context.drops_break_before(span.start),
        ),
        (
          outside.after,
          runs.has_decoration_starting_at(span.end),
          context.drops_break_after(span.end),
        ),
      ];
      let mut beside = Beside {
        decoration: false,
        text: [None, None],
        leftover: false,
      };
      for (index, (character, is_decoration, across_break)) in sides.into_iter().enumerate() {
        let character = character.filter(|c| is_delimiter(Some(*c)));
        if character.is_none() {
          continue;
        }
        // a delimiter character brought against the decoration by a dropped
        // line break is read differently once it's written there, so it's
        // treated as though it were a decoration and left alone
        if is_decoration || across_break {
          beside.decoration = true;
        }
        beside.text[index] = character;
        beside.leftover |= character == written;
      }
      beside
    }

    /// Whether the decoration can be written with the candidate, which the
    /// text beside it might not allow.
    fn allows(&self, candidate: &str, written: &str, decoration: &TextDecoration, context: &Context) -> bool {
      let candidate_char = candidate.chars().next();
      // the text would run into the delimiter, making a longer run of it that
      // means something else
      if self.text.contains(&candidate_char) {
        return false;
      }
      if !self.leftover {
        return true;
      }
      // what's left of the run becomes a run of its own, which is read by what
      // surrounds it and by how long it is, so it may pair up with another run
      // of the character it couldn't before -- the "rule of three" only bars
      // pairing by the length of the run as written. It's safe where there is
      // nothing of that character for it to pair with: no text holding a run
      // of it that could open or close emphasis, and no decoration around this
      // one written with it, which a run within its content could reach
      let Some(runs) = context.delimiter_runs() else {
        return false;
      };
      let written_char = written.chars().next().unwrap();
      if runs.has_pairable_run_away_from(decoration.span, written_char) {
        return false;
      }
      runs.decorations_around(decoration.span).all(|around| {
        // a decoration whose delimiter hasn't been decided yet is being decided
        // right now, and the one it wraps can't wait for it
        context
          .resolved_decoration_delimiter(around.start)
          .is_some_and(|delimiter| !delimiter.starts_with(written_char))
      })
    }
  }

  /// The characters the decoration is written between, leaving out the
  /// delimiters of the decoration it is nested directly within -- those are
  /// written out here too, so they are chosen to sit beside this one rather
  /// than being something this one has to avoid.
  ///
  /// Where the line break beside the decoration isn't written out, the
  /// character past it is what ends up against the delimiter, so that's what's
  /// read here.
  fn surroundings(decoration: &TextDecoration, parent_content: Option<Span>, context: &Context) -> Surroundings {
    let span = decoration.span;
    let before = match parent_content {
      Some(content) if content.start == span.start => None,
      _ => context
        .char_written_before(span.start)
        .or_else(|| context.file_text[..span.start].chars().next_back()),
    };
    let after = match parent_content {
      Some(content) if content.end == span.end => None,
      _ => context
        .char_written_after(span.end)
        .or_else(|| context.file_text[span.end..].chars().next()),
    };
    Surroundings { before, after }
  }

  fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric())
  }

  fn is_delimiter(c: Option<char>) -> bool {
    matches!(c, Some('*') | Some('_'))
  }

  /// Whether the character reads as a delimiter at all where the decoration is
  /// written, which the text on either side of it decides -- an underscore
  /// between two letters is one of them rather than a delimiter.
  fn delimits(decoration: &TextDecoration, delimiter: &str, outside: Surroundings, context: &Context) -> bool {
    let character = delimiter.chars().next().unwrap();
    let children = wrapped_content(decoration, delimiter, context);
    let content = content_span(children);
    let first = written_first_char(children.first(), content, context);
    let last = written_last_char(children.last(), content, context);
    // the opening run is written between what precedes the decoration and the
    // content it wraps, and the closing run between that content and what
    // follows the decoration
    let opening = Surroundings {
      before: outside.before,
      after: first,
    };
    let closing = Surroundings {
      before: last,
      after: outside.after,
    };
    // emphasis is paired by walking the closing runs of a block from left to
    // right and taking the nearest opening run before each of them, so an
    // opening run that could close as well is taken by whatever was written
    // before it rather than opening anything. The closing run is safe either
    // way: it comes after the opening one, so it is reached as a closer first
    run_only_opens(opening, character) && run_can_close(closing, character)
  }

  /// Whether the delimiter would run into the content it is written around,
  /// making a longer delimiter that means something else.
  fn collides(decoration: &TextDecoration, delimiter: &str, may_share_run: bool, context: &Context) -> bool {
    let character = delimiter.chars().next().unwrap();
    let children = wrapped_content(decoration, delimiter, context);
    let content = content_span(children);
    // emphasis at one end of strong, or strong at one end of emphasis, can share
    // a run of the character with what it's in, since a run is split up innermost
    // first (ex. `**a *b***`). That isn't so where it's all there is, because
    // `***a***` is always read as emphasis around strong
    let shares_run = |node: Option<&Node>| {
      may_share_run
        && children.len() > 1
        && matches!(node, Some(Node::TextDecoration(inner)) if inner.kind != decoration.kind)
    };
    let collides_with = |node: Option<&Node>, c: Option<char>| c == Some(character) && !shares_run(node);
    collides_with(children.first(), written_first_char(children.first(), content, context))
      || collides_with(children.last(), written_last_char(children.last(), content, context))
      || text_can_pair(children, character)
      // GitHub's autolinks read an underscore written against the end of a bare
      // url's domain into the domain, which then isn't one, so the url would stop
      // being a link
      || character == '_'
        && matches!(children.last(), Some(Node::Text(text)) if text_ends_with_bare_domain(text.text))
  }

  /// Whether the decoration is all that another emphasis or strong wraps, which
  /// puts the delimiters of the two directly against each other at both ends.
  fn is_whole_content(decoration: &TextDecoration, parent_content: Option<Span>, context: &Context) -> bool {
    // strikethrough's delimiters never run together with those of what it wraps
    let start = decoration.span.start;
    parent_content == Some(decoration.span) && is_delimiter(context.file_text[..start].chars().next_back())
  }

  /// The nodes the delimiter is written directly against.
  ///
  /// That is the content of the decoration, except where emphasis wraps
  /// nothing but strong written with the same character: there the two
  /// delimiters run together into `***`, which reads as emphasis around strong
  /// all the same, so it's the strong's content the run is written against.
  fn wrapped_content<'a>(decoration: &'a TextDecoration<'a>, delimiter: &str, context: &Context) -> &'a [Node<'a>] {
    if decoration.kind == TextDecorationKind::Emphasis {
      if let [Node::TextDecoration(strong)] = decoration.children {
        let content = content_span(decoration.children);
        if strong.kind == TextDecorationKind::Strong
          && decoration_delimiter(strong, content, context).starts_with(delimiter)
        {
          return strong.children;
        }
      }
    }
    decoration.children
  }
}

/// The extent of what a decoration wraps, which is what its delimiters are
/// written directly against.
fn content_span(children: &[Node]) -> Option<Span> {
  Some(Span::new(children.first()?.span().start, children.last()?.span().end))
}

/// The delimiter the decoration was written with in the file.
fn written_delimiter(decoration: &TextDecoration, context: &Context) -> &'static str {
  let written = context.file_text.as_bytes().get(decoration.span.start).copied();
  match (decoration.kind, written) {
    (TextDecorationKind::Emphasis, Some(b'_')) => "_",
    (TextDecorationKind::Emphasis, _) => "*",
    (TextDecorationKind::Strong, Some(b'_')) => "__",
    (TextDecorationKind::Strong, _) => "**",
    (TextDecorationKind::Strikethrough, _) => {
      if context.file_text[decoration.span.start..].starts_with("~~") {
        "~~"
      } else {
        "~"
      }
    }
  }
}

/// The character the text ends with, unless a backslash escapes it and so
/// keeps it from merging with whatever follows.
fn last_unescaped_char(text: &str) -> Option<char> {
  let last = text.chars().next_back()?;
  let backslashes = text[..text.len() - last.len_utf8()]
    .chars()
    .rev()
    .take_while(|c| *c == '\\')
    .count();
  (backslashes % 2 == 0).then_some(last)
}

/// Whether any text within the nodes holds a run of the character that could
/// pair with a delimiter of that character written around them, which would
/// split that delimiter apart.
fn text_can_pair(nodes: &[Node], delimiter: char) -> bool {
  nodes.iter().any(|node| match node {
    Node::Text(text) => can_pair_with_delimiter(text.text, delimiter),
    // a decoration's own delimiters pair with each other rather than reaching
    // out, but the text it wraps is still text within this one
    node => text_can_pair(node.children(), delimiter),
  })
}

/// Whether the text holds a run of the character that could open or close
/// emphasis, and so pair with a delimiter of that character around it.
fn can_pair_with_delimiter(text: &str, delimiter: char) -> bool {
  unescaped_delimiter_runs(text)
    .filter(|(_, _, c)| *c == delimiter)
    .any(|(start, end, _)| {
      // what sits outside the text is the delimiter this could pair with, or
      // another node's punctuation -- either way, not whitespace
      let before = text[..start].chars().next_back().unwrap_or(delimiter);
      let after = text[end..].chars().next().unwrap_or(delimiter);
      let surroundings = Surroundings {
        before: Some(before),
        after: Some(after),
      };
      run_can_pair(surroundings, delimiter)
    })
}

/// Each run of `*` or `_` within the text that a backslash doesn't escape, as
/// where it starts and ends and the character it's made of.
fn unescaped_delimiter_runs(text: &str) -> impl Iterator<Item = (usize, usize, char)> + '_ {
  // the characters looked for are ascii, so they're never a byte of another
  // character, and skipping the first byte of an escaped character that isn't
  // one of them leaves the rest of its bytes to be skipped as well
  let bytes = text.as_bytes();
  let mut index = 0;
  std::iter::from_fn(move || {
    while let Some(offset) = memchr::memchr3(b'\\', b'*', b'_', bytes.get(index..)?) {
      let start = index + offset;
      let byte = bytes[start];
      if byte == b'\\' {
        // an escaped character is text of its own and pairs with nothing
        index = start + 2;
        continue;
      }
      let mut end = start + 1;
      while bytes.get(end) == Some(&byte) {
        end += 1;
      }
      index = end;
      return Some((start, end, byte as char));
    }
    None
  })
}

/// The characters written on either side of a run of delimiters, which is what
/// decides whether the run reads as a delimiter at all. `None` stands for the
/// edge of the text, which reads the same as whitespace.
#[derive(Clone, Copy)]
struct Surroundings {
  before: Option<char>,
  after: Option<char>,
}

/// Whether a run of the character written within those surroundings can open or
/// close emphasis, which is the "flanking" rule of the CommonMark spec.
fn run_can_pair(surroundings: Surroundings, delimiter: char) -> bool {
  run_can_open(surroundings, delimiter) || run_can_close(surroundings, delimiter)
}

/// Whether a run of the character written within those surroundings opens
/// emphasis and nothing else, so that no run written before it can take it for
/// a closing run of its own.
fn run_only_opens(surroundings: Surroundings, delimiter: char) -> bool {
  run_can_open(surroundings, delimiter) && !run_can_close(surroundings, delimiter)
}

/// Whether a run of the character written within those surroundings opens
/// emphasis.
fn run_can_open(surroundings: Surroundings, delimiter: char) -> bool {
  let flanking = Flanking::new(surroundings);
  if delimiter == '_' {
    // `_` can't be used within a word
    flanking.left && (!flanking.right || flanking.before_punctuation)
  } else {
    flanking.left
  }
}

/// Whether a run of the character written within those surroundings closes
/// emphasis.
fn run_can_close(surroundings: Surroundings, delimiter: char) -> bool {
  let flanking = Flanking::new(surroundings);
  if delimiter == '_' {
    flanking.right && (!flanking.left || flanking.after_punctuation)
  } else {
    flanking.right
  }
}

/// Which sides of a run of delimiters have text against them, which is what
/// decides whether the run opens emphasis, closes it, or does neither.
struct Flanking {
  left: bool,
  right: bool,
  before_punctuation: bool,
  after_punctuation: bool,
}

impl Flanking {
  fn new(Surroundings { before, after }: Surroundings) -> Flanking {
    let before_whitespace = before.is_none_or(char::is_whitespace);
    let after_whitespace = after.is_none_or(char::is_whitespace);
    let before_punctuation = before.is_some_and(is_markdown_punctuation);
    let after_punctuation = after.is_some_and(is_markdown_punctuation);
    Flanking {
      left: !after_whitespace && (!after_punctuation || before_whitespace || before_punctuation),
      right: !before_whitespace && (!before_punctuation || after_whitespace || after_punctuation),
      before_punctuation,
      after_punctuation,
    }
  }
}

/// The character the node is written out beginning with, as far as a delimiter
/// beside it could run into.
fn written_first_char(node: Option<&Node>, parent_content: Option<Span>, context: &Context) -> Option<char> {
  match node? {
    Node::Text(text) => text.text.chars().next(),
    Node::TextDecoration(decoration) => decoration_delimiter(decoration, parent_content, context).chars().next(),
    Node::Code(_) => Some('`'),
    Node::Html(html) => html.text.chars().next(),
    Node::InlineMath(_) | Node::DisplayMath(_) => Some('$'),
    Node::AutoLink(_) => Some('<'),
    Node::InlineLink(_) | Node::ReferenceLink(_) | Node::ShortcutLink(_) | Node::FootnoteReference(_) => Some('['),
    Node::InlineImage(_) | Node::ReferenceImage(_) | Node::ShortcutImage(_) => Some('!'),
    _ => None,
  }
}

/// The character the node is written out ending with.
fn written_last_char(node: Option<&Node>, parent_content: Option<Span>, context: &Context) -> Option<char> {
  match node? {
    Node::Text(text) => last_unescaped_char(text.text),
    Node::TextDecoration(decoration) => decoration_delimiter(decoration, parent_content, context).chars().last(),
    Node::Code(_) => Some('`'),
    Node::Html(html) => html.text.chars().last(),
    Node::InlineMath(_) | Node::DisplayMath(_) => Some('$'),
    Node::AutoLink(_) => Some('>'),
    Node::InlineLink(_) | Node::InlineImage(_) => Some(')'),
    Node::ReferenceLink(_)
    | Node::ShortcutLink(_)
    | Node::ReferenceImage(_)
    | Node::ShortcutImage(_)
    | Node::FootnoteReference(_) => Some(']'),
    _ => None,
  }
}

fn gen_html<'a>(node: &Html<'a>, ctx: &mut Context<'a>) -> PrintItems<'a> {
  // the indentation the formatter wrote the block's content with isn't the
  // block's own
  let pad_len = if node.is_block {
    ctx.content_pad_len(node.text, node.span.start)
  } else {
    0
  };
  let text = &node.text[pad_len..];
  let span = Span::new(node.span.start + pad_len, node.span.end);
  // only a block of html is laid out: an inline tag is one node of the text
  // around it, where the printer is already deciding where the lines go.
  // A block written with indentation of its own is left alone, because that
  // indentation says where the author put the block within what holds it and
  // laying the block out again would take it somewhere else.
  let is_indented = text.starts_with(SPACES);
  let is_ignored = ctx.has_ignore_comment(text);
  if node.is_block && !is_indented && !is_ignored && !ctx.configuration.html_skip_format {
    let line_width = std::cmp::max(10, ctx.configuration.line_width as i32 - ctx.indent_level as i32) as u32;
    let options = crate::html::HtmlFormatOptions {
      line_width,
      use_tabs: ctx.configuration.html_use_tabs,
      indent_width: ctx.configuration.html_indent_width,
      self_closing_space: ctx.configuration.html_self_closing_space,
      prefer_single_line: ctx.configuration.html_prefer_single_line,
    };
    // an html block is very often a fragment, because a blank line closes the
    // block and leaves its closing tag to a block of its own -- whatever the
    // formatter can't take apart and put back together is left as it was
    if let Ok(formatted) = crate::html::format_html(text, &options, ctx.arena.bump()) {
      // the block has to still be the one block it was written as: a first
      // line that starts another kind of block, or text moved past what closes
      // this one, would leave the rest of it to be read as markdown
      if is_whole_html_block(text, &formatted) {
        let mut items = PrintItems::new(ctx.arena);
        items.push_sc(sc!("")); // force first line indentation
        items.extend(ir_helpers::gen_from_string(
          ctx.arena,
          ctx.arena.bump().alloc_str(&formatted),
        ));
        return items;
      }
    }
  }
  gen_range(span, ctx)
}

fn gen_display_math<'a>(node: &DisplayMath<'a>, ctx: &mut Context<'a>) -> PrintItems<'a> {
  gen_range(node.span, ctx)
}

fn gen_inline_math<'a>(node: &InlineMath<'a>, ctx: &mut Context<'a>) -> PrintItems<'a> {
  gen_range(node.span, ctx)
}

/// Writes out text the formatter was told to leave alone as it was written,
/// apart from what the containers around it write out themselves: the block
/// quote markers and the indentation of the list items each line is within.
/// Every line is written as a line of its own, so that the printer writes
/// that prefix before it the way it does for any other line.
///
/// The first line is stripped of its prefix only where it starts a line of
/// the file, as text that follows a comment on its line is written on from
/// where the comment ends.
fn gen_ignored_text<'a>(text: &'a str, starts_line: bool, context: &Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  for (index, line) in text.split('\n').enumerate() {
    if index > 0 {
      items.push_signal(Signal::NewLine);
    }
    let line = line.strip_suffix('\r').unwrap_or(line);
    let line = if index > 0 || starts_line {
      strip_container_prefix(line, context)
    } else {
      line
    };
    if !line.is_empty() {
      items.extend(ir_helpers::gen_from_raw_string(context.arena, line));
    }
  }
  items
}

/// Strips what the containers the line is within write before it: the marker
/// of each block quote, then the indentation of the list items inside the
/// innermost one, along with that of the text beside a task list marker. Only
/// as much indentation as those write is stripped, so that anything indented
/// further keeps what it was indented by.
fn strip_container_prefix<'a>(line: &'a str, context: &Context) -> &'a str {
  let mut rest = strip_markers_of_depth(line, context.block_quote_depth());
  let mut columns = context.indent_within_block_quote() + context.task_list_text_indent;
  while columns > 0 {
    let Some(stripped) = rest.strip_prefix([' ', '\t']) else {
      break;
    };
    columns = columns.saturating_sub(if rest.starts_with('\t') { 4 } else { 1 });
    rest = stripped;
  }
  rest
}

/// Writes out the text of the span as it is in the file, apart from the block
/// quote markers that the printer writes out itself.
fn gen_range<'a>(span: Span, ctx: &mut Context<'a>) -> PrintItems<'a> {
  let text = span.text(ctx.file_text).trim_end_matches(WHITESPACE);
  if text.is_empty() {
    return PrintItems::new(ctx.arena);
  }
  let mut items = PrintItems::new(ctx.arena);
  items.push_sc(sc!("")); // force first line indentation
  let text = match strip_raw_block_quote_markers(text, ctx) {
    Cow::Borrowed(text) => ctx.alloc_cow_str(trim_line_ends(text)),
    Cow::Owned(text) => ctx.alloc_str(&trim_line_ends(&text)),
  };
  items.extend(ir_helpers::gen_from_raw_string(ctx.arena, text));
  items
}

/// Trims the whitespace written at the end of each line, which is only a space
/// or a tab -- a character that merely looks like one is text of the line.
fn trim_line_ends(text: &str) -> Cow<'_, str> {
  if !text.split('\n').any(|line| line.ends_with(SPACES)) {
    return Cow::Borrowed(text);
  }
  let mut result = String::with_capacity(text.len());
  for (index, line) in text.split('\n').enumerate() {
    if index > 0 {
      result.push('\n');
    }
    result.push_str(line.trim_end_matches(SPACES));
  }
  Cow::Owned(result)
}

/// Removes the block quote markers that the continued lines of raw text picked
/// up from the file, keeping the indentation that follows them.
///
/// Only the markers the surrounding block quotes contributed are removed,
/// since the printer writes back exactly that many. Any further ones are the
/// text's own.
fn strip_raw_block_quote_markers<'a>(text: &'a str, context: &Context) -> Cow<'a, str> {
  let depth = context.block_quote_depth();
  // the first line is written out where the printer has already put the
  // markers, so only what follows it can have picked any up
  let continued_lines = || text.split('\n').skip(1);
  if depth == 0 || !continued_lines().any(|line| strip_markers_of_depth(line, depth).len() != line.len()) {
    return Cow::Borrowed(text);
  }

  let mut result = String::with_capacity(text.len());
  result.push_str(text.split('\n').next().unwrap_or(""));
  for line in continued_lines() {
    result.push('\n');
    result.push_str(strip_markers_of_depth(line, depth));
  }
  Cow::Owned(result)
}

/// Strips the markers of as many block quotes as the line is written within.
fn strip_markers_of_depth(line: &str, depth: usize) -> &str {
  let mut line = line;
  for _ in 0..depth {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let Some(rest) = trimmed.strip_prefix('>') else {
      return line;
    };
    // a single space after a marker is part of it
    line = rest.strip_prefix(' ').unwrap_or(rest);
  }
  line
}

fn gen_footnote_reference<'a>(footnote_reference: &FootnoteReference<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  items.push_str_runtime_width_computed(
    bumpalo::format!(in context.arena.bump(), "[^{}]", footnote_reference.name.trim_matches(WHITESPACE))
      .into_bump_str(),
  );
  ir_helpers::new_line_group(items)
}

fn gen_footnote_definition<'a>(
  footnote_definition: &FootnoteDefinition<'a>,
  context: &mut Context<'a>,
) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  items.push_str_runtime_width_computed(
    bumpalo::format!(in context.arena.bump(), "[^{}]: ", footnote_definition.name.trim_matches(WHITESPACE))
      .into_bump_str(),
  );
  items.extend(with_indent_times(gen_nodes(footnote_definition.children, context), 4));
  items
}

fn gen_python_markdown_block<'a>(block: &PythonMarkdownBlock<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = gen_text_with_tabs(context.arena, block.header);
  let Some(first) = block.children.first() else {
    return items;
  };
  let mut content = PrintItems::new(context.arena);
  content.push_signal(Signal::NewLine);
  // the content may start right beneath the header or after a blank line,
  // which reads the same
  if context.has_leading_blankline(first.span().start) {
    content.push_signal(Signal::NewLine);
  }
  // the content is laid out at the width its indentation leaves
  context.indent_level += 4;
  content.extend(gen_nodes(block.children, context));
  context.indent_level -= 4;
  items.extend(with_indent_times(content, 4));
  items
}

fn gen_inline_link<'a>(link: &InlineLink<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  context.with_no_text_wrap(|context| {
    let mut items = PrintItems::new(context.arena);
    items.push_sc(sc!("["));
    items.extend(gen_nodes(link.children, context));
    items.push_sc(sc!("]"));
    items.push_sc(sc!("("));
    items.extend(gen_inline_destination(link.url, link.title.is_some(), context));
    if let Some(title) = link.title {
      items.extend(gen_title(title, context));
    }
    items.push_sc(sc!(")"));

    ir_helpers::new_line_group(items)
  })
}

/// Writes out the destination of an inline link or image.
fn gen_inline_destination<'a>(url: &'a str, has_title: bool, context: &Context<'a>) -> PrintItems<'a> {
  let url = format_raw_link_destination(url.trim_matches(WHITESPACE));
  if url.is_empty() && has_title {
    // without these, the title would be read as the destination
    let mut items = PrintItems::new(context.arena);
    items.push_sc(sc!("<>"));
    items
  } else {
    gen_link_destination_text(url, context)
  }
}

/// Writes out a rendered link destination, handling the characters the printer
/// can't be handed as part of a string.
fn gen_link_destination_text<'a>(text: Cow<'a, str>, context: &Context<'a>) -> PrintItems<'a> {
  // a destination can't contain a line ending in either of its forms, so keep
  // one as the character reference it could only have come from
  let text = if text.contains(['\n', '\r']) {
    context.alloc_str(&text.replace('\r', "&#13;").replace('\n', "&#10;"))
  } else {
    context.alloc_cow_str(text)
  };
  gen_text_with_tabs(context.arena, text)
}

/// Generates an image's alt text, which is the raw text from the file.
fn gen_image_alt_text<'a>(text: &'a str, context: &Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  items.push_sc(sc!("!["));
  items.extend(gen_raw_text(text.trim_matches(WHITESPACE), context));
  items.push_sc(sc!("]"));
  items
}

/// Generates the label of a reference image or link.
fn gen_reference_label<'a>(reference: &'a str, context: &Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  items.push_sc(sc!("["));
  items.extend(gen_raw_text(reference.trim_matches(WHITESPACE), context));
  items.push_sc(sc!("]"));
  items
}

/// Generates the title that follows an inline image or link's destination.
///
/// A title continued onto another line loses that line's indentation, since
/// there's no telling apart the indentation that's part of the title from the
/// indentation the enclosing list item or block quote gave it.
fn gen_title<'a>(title: &'a str, context: &Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  items.push_sc(sc!(" \""));
  items.extend(gen_raw_text(
    context.alloc_cow_str(escape_title(title.trim_matches(WHITESPACE))),
    context,
  ));
  items.push_sc(sc!("\""));
  items
}

/// Escapes the double quotes of a title that aren't escaped already, since a
/// title is always written out within them.
fn escape_title(title: &str) -> Cow<'_, str> {
  if !title.contains('"') && !title.ends_with('\\') {
    return Cow::Borrowed(title);
  }
  let mut text = String::with_capacity(title.len() + 2);
  let mut chars = title.chars();
  while let Some(c) = chars.next() {
    match c {
      '\\' => {
        text.push('\\');
        // a trailing backslash would escape the closing quote, so it escapes
        // itself instead
        text.push(chars.next().unwrap_or('\\'));
      }
      '"' => text.push_str("\\\""),
      _ => text.push(c),
    }
  }
  Cow::Owned(text)
}

/// Generates raw text from the file that may span multiple lines.
///
/// The printer requires the strings it's given to be a single line, so the
/// line breaks the text contains need to be sent as print items instead.
fn gen_raw_text<'a>(text: &'a str, context: &Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  // a line ending may be in either of its forms, so split on both characters
  // and skip the empty text a carriage return and line feed pair leaves behind
  let mut lines = text.split(['\r', '\n']).filter(|line| !line.is_empty());
  if let Some(line) = lines.next() {
    items.extend(gen_text_with_tabs(context.arena, line.trim_end_matches(SPACES)));
  }
  for line in lines {
    // a label, a title, and an image's alt text are not prose, so a sentence
    // within one says nothing about where its line breaks belong
    items.extend(get_newline_wrapping_based_on_config(context, false));
    // the printer provides the indentation and block quote markers of a
    // continued line, so drop the ones this picked up from the file
    let line = strip_block_quote_markers(line, context);
    items.extend(gen_text_with_tabs(context.arena, line.trim_end_matches(SPACES)));
  }
  items
}

/// Strips the markers a line of raw text picked up by continuing within a
/// block quote.
fn strip_block_quote_markers<'a>(line: &'a str, context: &Context) -> &'a str {
  let mut line = line.trim_start_matches(SPACES);
  if context.is_in_block_quote() {
    while let Some(rest) = line.strip_prefix('>') {
      line = rest.trim_start_matches(SPACES);
    }
  }
  line
}

/// Writes the word, breaking it up at the sentences that end within it.
///
/// A run of a script written without spaces between its words holds no space
/// for the sentences in it to be separated at, so without this they would be
/// written on the one line however many of them there were.
///
/// Only a break with one of that script's characters on either side can be
/// written, the same as in [`gen_word_with_unspaced_script_breaks`]: anywhere
/// else the break would be read back as a space that wasn't written, and the
/// text after it could begin a block of its own at the start of the line.
fn gen_word_with_sentence_breaks<'a>(arena: &'a Arena, word: &'a str) -> PrintItems<'a> {
  let mut items = PrintItems::new(arena);
  let mut segment_start = 0;
  let mut last_char: Option<char> = None;
  for (index, character) in word.char_indices() {
    if matches!(last_char, Some(last) if breaks_between_sentences(last, character)) {
      items.extend(gen_text_with_tabs(arena, &word[segment_start..index]));
      items.extend(new_line_or_nothing_if_newlines_disabled(arena));
      segment_start = index;
    }
    last_char = Some(character);
  }
  items.extend(gen_text_with_tabs(arena, &word[segment_start..]));
  return items;

  /// Only the character beside the terminator decides this. What a longer look
  /// ahead would read stops at the end of the word, which the line below can be
  /// drawn up into, so the same text would be read two ways on two passes.
  fn breaks_between_sentences(last: char, next: char) -> bool {
    utils::ends_unspaced_script_sentence(last)
      && utils::is_unspaced_script(next)
      && !utils::forbids_line_break_before(next)
      // a mark that opens a phrase says nothing about whether a sentence begins
      // after it, so it stays with the sentence it was written against
      && !utils::forbids_line_break_after(next)
  }
}

/// Writes the word, breaking it up where a line can be broken within a script
/// written without spaces between its words.
///
/// A run of such a script holds no spaces for the line to be broken at, so
/// without this it would be written on one line however long it ran. Only a
/// break with one of its characters on either side can be written: anywhere
/// else the break would be read back as a space that wasn't written.
///
/// This is only done when `wrapUnspacedScripts` is on. A break between two
/// such characters reads as nothing per the CSS Text spec, but Chromium and
/// WebKit render it as a space, so by default the run is left whole rather
/// than have a break the formatter wrote show up in the rendered text.
fn gen_word_with_unspaced_script_breaks<'a>(word: &'a str, context: &Context<'a>) -> PrintItems<'a> {
  if !context.configuration.wrap_unspaced_scripts {
    return gen_text_with_tabs(context.arena, word);
  }
  if context.configuration.text_wrap == TextWrap::Sentence && !context.is_text_wrap_disabled() {
    return gen_word_with_sentence_breaks(context.arena, word);
  }
  if !wraps_at_the_line_width(context) {
    return gen_text_with_tabs(context.arena, word);
  }

  let mut items = PrintItems::new(context.arena);
  let mut segment_start = 0;
  let mut last_char: Option<char> = None;
  for (index, character) in word.char_indices() {
    if matches!(last_char, Some(last) if can_break_between_unspaced_script_chars(last, character)) {
      items.extend(gen_text_with_tabs(context.arena, &word[segment_start..index]));
      items.push_signal(Signal::PossibleNewLine);
      segment_start = index;
    }
    last_char = Some(character);
  }
  items.extend(gen_text_with_tabs(context.arena, &word[segment_start..]));

  items
}

/// Writes out text, sending any tab it has as a signal, since the printer
/// can't be handed one as part of a string.
fn gen_text_with_tabs<'a>(arena: &'a Arena, text: &'a str) -> PrintItems<'a> {
  let mut items = PrintItems::new(arena);
  if !has_tab(text) {
    items.push_str_runtime_width_computed(text);
    return items;
  }

  for (i, part) in text.split('\t').enumerate() {
    if i > 0 {
      items.push_signal(Signal::Tab);
    }
    if !part.is_empty() {
      items.push_str_runtime_width_computed(part);
    }
  }
  items
}

fn has_tab(text: &str) -> bool {
  memchr::memchr(b'\t', text.as_bytes()).is_some()
}

/// The width the text is displayed with, which is its length when it's all
/// printable ascii.
fn text_width(text: &str) -> usize {
  if text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
    text.len()
  } else {
    UnicodeWidthStr::width(text)
  }
}

/// Whether the destination has to be written within pointy brackets, which is
/// when it starts with `<`, holds a space or an ascii control character, or has
/// unbalanced parentheses.
fn link_destination_needs_pointy_brackets(destination: &str) -> bool {
  let mut chars = destination.chars().peekable();
  let mut parentheses_depth = 0;
  let mut is_first = true;
  while let Some(c) = chars.next() {
    // an escaped character stands for itself once the escape is resolved
    let c = if c == '\\' && chars.peek().is_some_and(|next| next.is_ascii_punctuation()) {
      chars.next().unwrap()
    } else {
      c
    };
    match c {
      '<' if is_first => return true,
      c if c == ' ' || c.is_ascii_control() => return true,
      '(' => parentheses_depth += 1,
      ')' => parentheses_depth -= 1,
      _ => (),
    }
    is_first = false;
    if parentheses_depth < 0 {
      return true;
    }
  }
  parentheses_depth != 0
}

fn gen_reference_link<'a>(link: &ReferenceLink<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  context.with_no_text_wrap(|context| {
    let mut items = PrintItems::new(context.arena);
    items.push_sc(sc!("["));
    // a collapsed reference is named by its own text, so that text is kept as
    // it was written rather than being normalized out of matching
    items.extend(gen_link_text(link.children, link.is_collapsed, context));
    items.push_sc(sc!("]"));
    items.extend(gen_reference_label(
      if link.is_collapsed { "" } else { link.reference },
      context,
    ));
    ir_helpers::new_line_group(items)
  })
}

/// Writes out the text between a link's brackets, keeping it exactly as it was
/// written where that text is the name the link is matched by.
fn gen_link_text<'a>(children: &[Node<'a>], is_the_name: bool, context: &mut Context<'a>) -> PrintItems<'a> {
  if is_the_name {
    context.with_preserved_decorations(|context| gen_nodes(children, context))
  } else {
    gen_nodes(children, context)
  }
}

fn gen_shortcut_link<'a>(link: &ShortcutLink<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  context.with_no_text_wrap(|context| {
    let mut items = PrintItems::new(context.arena);
    items.push_sc(sc!("["));
    items.extend(gen_link_text(link.children, true, context));
    items.push_sc(sc!("]"));
    ir_helpers::new_line_group(items)
  })
}

fn gen_auto_link<'a>(link: &AutoLink<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  // auto-links can't contain spaces, but do this anyway just in case
  context.with_no_text_wrap(|context| {
    let mut items = PrintItems::new(context.arena);
    items.push_sc(sc!("<"));
    items.extend(gen_nodes(link.children, context));
    items.push_sc(sc!(">"));
    ir_helpers::new_line_group(items)
  })
}

fn gen_link_reference<'a>(link_ref: &LinkReference<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  items.extend(gen_reference_label(link_ref.name, context));
  items.push_sc(sc!(": "));

  let url = format_raw_link_destination(link_ref.link.trim_matches(WHITESPACE));
  if url.is_empty() {
    // unlike an inline link, a link reference definition can't have an
    // empty destination without these
    items.push_sc(sc!("<>"));
  } else {
    items.extend(gen_link_destination_text(url, context));
  }

  if let Some(title) = link_ref.title {
    items.extend(gen_title(title, context));
  }
  ir_helpers::new_line_group(items)
}

/// Renders a link destination that's still in the raw form it has in the file.
///
/// The escapes the author wrote are kept as they are, because resolving them
/// would also resolve any character reference, and there's no way to tell a
/// resolved one apart from text that merely looks like one.
fn format_raw_link_destination(destination: &str) -> Cow<'_, str> {
  let destination = destination
    .strip_prefix('<')
    .and_then(|destination| destination.strip_suffix('>'))
    .unwrap_or(destination);
  let needs_pointy_brackets = link_destination_needs_pointy_brackets(destination);
  // the overwhelmingly common destination is written back out as it is
  if !needs_pointy_brackets && !destination.contains('\\') {
    return Cow::Borrowed(destination);
  }

  let mut text = String::with_capacity(destination.len() + 2);
  if needs_pointy_brackets {
    text.push('<');
  }
  let mut chars = destination.chars();
  while let Some(c) = chars.next() {
    match c {
      // pointy brackets only need escaping when they're within pointy brackets
      '<' | '>' if needs_pointy_brackets => {
        text.push('\\');
        text.push(c);
      }
      '\\' => match chars.next() {
        // parentheses are escaped for the sake of the surrounding form, which
        // has been decided here, so drop the escapes and let the form decide
        Some(escaped @ ('(' | ')')) => text.push(escaped),
        Some(escaped) => {
          text.push('\\');
          text.push(escaped);
        }
        // a trailing backslash would escape whatever comes after the destination
        None => text.push_str(r"\\"),
      },
      _ => text.push(c),
    }
  }
  if needs_pointy_brackets {
    text.push('>');
  }
  Cow::Owned(text)
}

fn gen_inline_image<'a>(image: &InlineImage<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  context.with_no_text_wrap(|context| {
    let mut items = PrintItems::new(context.arena);
    items.extend(gen_image_alt_text(image.text, context));
    items.push_sc(sc!("("));
    // like a link reference definition, this is the raw text from the file
    items.extend(gen_inline_destination(image.url, image.title.is_some(), context));
    if let Some(title) = image.title {
      items.extend(gen_title(title, context));
    }
    items.push_sc(sc!(")"));
    ir_helpers::new_line_group(items)
  })
}

fn gen_reference_image<'a>(image: &ReferenceImage<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  context.with_no_text_wrap(|context| {
    let mut items = PrintItems::new(context.arena);
    items.extend(gen_image_alt_text(image.text, context));
    items.extend(gen_reference_label(image.reference, context));
    ir_helpers::new_line_group(items)
  })
}

fn gen_shortcut_image<'a>(image: &ShortcutImage<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  context.with_no_text_wrap(|context| {
    let mut items = PrintItems::new(context.arena);
    items.extend(gen_image_alt_text(image.text, context));
    ir_helpers::new_line_group(items)
  })
}

/// Somewhere to write a list item's marker that costs nothing to have.
///
/// The printer copies what it is given into its own memory, so a marker only
/// has to be spelled out somewhere long enough to hand over -- and every marker
/// is short enough to spell out on the stack.
#[derive(Default)]
struct MarkerBuffer {
  bytes: [u8; MarkerBuffer::LEN],
}

impl MarkerBuffer {
  /// Room for the longest marker, which is a `u64` written out in full
  /// followed by the character that ends it.
  const LEN: usize = 24;

  /// Writes a numbered marker (ex. `12.`).
  fn write(&mut self, index: u64, end_char: &str) -> &str {
    use std::io::Write;
    let mut rest = &mut self.bytes[..];
    // the buffer has room for the longest of these, so writing can't fail
    let _ = write!(rest, "{}{}", index, end_char);
    let written = MarkerBuffer::LEN - rest.len();
    std::str::from_utf8(&self.bytes[..written]).unwrap()
  }

  /// Writes a bullet marker (ex. `-`).
  fn write_char(&mut self, marker: char) -> &str {
    marker.encode_utf8(&mut self.bytes)
  }
}

fn gen_list<'a>(list: &List<'a>, is_alternate: bool, context: &mut Context<'a>) -> PrintItems<'a> {
  context.mark_in_list(|context| {
    let mut items = PrintItems::new(context.arena);

    for (index, child) in list.children.iter().enumerate() {
      if index > 0 {
        items.extend(get_blank_lines(
          context.arena,
          context.get_leading_blank_lines(child.span().start),
        ));
      }
      let mut buffer = MarkerBuffer::default();
      let beside = context.take_bullets_beside();
      let mut bullets_beside = 0;
      let prefix_text = if let Some(start_index) = list.start_index {
        let end_char = if is_alternate { ")" } else { "." };
        let repeats_number = match context.configuration.list_ordered_numbering {
          ListOrderedNumbering::Auto => is_all_ones_list(list, context),
          ListOrderedNumbering::Ascending => false,
          ListOrderedNumbering::Same => true,
        };
        let display_index = if repeats_number {
          start_index
        } else if start_index + list.children.len() as u64 > MAX_LIST_NUMBER + 1 {
          // a marker of more than nine digits starts no list item, so the
          // numbers are kept as written rather than counted past that
          written_list_number(child, context).unwrap_or(start_index + index as u64)
        } else {
          start_index + index as u64
        };
        buffer.write(display_index, end_char)
      } else {
        let mut list_char = context.configuration.list_unordered_marker.list_char(is_alternate);
        bullets_beside = match beside {
          Some((character, count)) if character == list_char => count + 1,
          _ => 1,
        };
        // three or more bullets of one character with nothing else on the line
        // read as a thematic break rather than as the markers they are, so the
        // last of them is written with the other character
        if bullets_beside >= 3 && line_ends_at_marker(child, context) {
          list_char = context.configuration.list_unordered_marker.list_char(!is_alternate);
          bullets_beside = 1;
        }
        buffer.write_char(list_char)
      };
      let marker_width = prefix_text.chars().count() as u32 + 1;
      // an item holding a block of Python-Markdown's written where
      // Python-Markdown starts the item's content is kept indented that way,
      // or Python-Markdown would no longer read the block as within the item
      let uses_python_markdown_indent = matches!(
        context.configuration.list_indent_kind,
        crate::configuration::ListIndentKind::PythonMarkdown
      ) || matches!(child, Node::Item(item) if item.uses_python_markdown_indent);
      // a list beside the marker starts where the marker leaves the line,
      // so the lines of that list have to line up with it
      let is_list_beside_marker = matches!(child, Node::Item(item) if has_list_beside_marker(item, context));
      // Python-Markdown starts the content of an item with a marker wider than
      // four columns (ex. `100. `) before CommonMark does, so a block of
      // Python-Markdown's within it and what follows the block are written
      // where Python-Markdown starts the content, and what comes before the
      // block where CommonMark does
      let text_indent = match child {
        Node::Item(item) if item.python_markdown_start.is_some() && !is_list_beside_marker => {
          marker_width.saturating_sub(4)
        }
        _ => 0,
      };
      let indent_increment = if text_indent > 0 {
        4
      } else if uses_python_markdown_indent && !is_list_beside_marker {
        std::cmp::max(marker_width, 4)
      } else {
        marker_width
      };
      let marker = ListItemMarker {
        // only a bullet marker shares its character with a thematic break
        char: list.start_index.is_none().then(|| prefix_text.chars().next()).flatten(),
        lines_up: indent_increment + text_indent == marker_width,
        bullets_beside,
        text_indent,
      };
      context.indent_level += indent_increment;
      items.push_str(prefix_text);
      // the space is dropped where nothing follows it on the line, so an item
      // with nothing in it is written as the marker alone. Whether anything
      // does follow is the item's to say, not something to measure: content of
      // no width is content all the same
      items.push_signal(Signal::SpaceIfNotTrailing);
      let child_items = context.mark_in_list_item(marker, |context| {
        context.with_content_pad(indent_increment.saturating_sub(marker_width), |context| {
          generate(child, context)
        })
      });
      items.extend(with_indent_times(child_items, indent_increment));
      context.indent_level -= indent_increment;
    }

    items
  })
}

/// Whether nothing is written after the item's marker on the line it begins,
/// which leaves that line holding only markers.
fn line_ends_at_marker(item: &Node, context: &Context) -> bool {
  let Node::Item(item) = item else {
    return false;
  };
  item.marker.is_none()
    && match item.children.first() {
      // what an item begins with is written beside its marker, unless a blank
      // line puts it on a line of its own
      Some(first) => context.has_leading_blankline(first.span().start),
      // an item holding nothing but lists has them written beside its marker
      None => item.sub_lists.is_empty(),
    }
}

/// Whether the item begins with a list that's written beside its marker.
fn has_list_beside_marker(item: &Item, context: &Context) -> bool {
  item.marker.is_none()
    && match item.children.first() {
      Some(first @ Node::List(_)) => !context.has_leading_blankline(first.span().start),
      Some(_) => false,
      None => !item.sub_lists.is_empty(),
    }
}

fn gen_item<'a>(item: &Item<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);

  if let Some(marker) = &item.marker {
    let first_beside = item
      .children
      .first()
      .filter(|first| is_written_beside_task_list_marker(first, marker, context));
    items.extend(gen_task_list_marker(marker, first_beside.is_some(), context));
    // what follows the marker on its line is read as the text of the
    // paragraph the marker begins, so anything else the item begins with is
    // written on the lines below it
    match first_beside {
      Some(first) => {
        items.push_space();
        context.mark_after_task_list_marker(first.span().start);
      }
      None => {
        let first = item.children.first();
        // cmark-gfm only reads a task list marker that has whitespace after it
        // on its line, so the space the file had there is kept
        if has_space_after(marker, context) {
          items.push_sc(sc!(" "));
        }
        if let Some(first) = first.or(item.sub_lists.first()) {
          let blank_lines = get_blank_lines_above(first, 0, context);
          items.extend(get_blank_lines(context.arena, blank_lines));
          // without a space after it, cmark-gfm reads the marker as the
          // paragraph `[ ]`, which dashes directly below would underline into
          // a heading
          if blank_lines == 0 {
            context.mark_after_paragraph();
            // that paragraph is part of the text of a setext heading below
            // it, so the heading is kept setext like one beside the marker
            if matches!(first, Node::Heading(heading) if heading.style == crate::parser::HeadingStyle::Setext) {
              context.mark_after_task_list_marker(first.span().start);
            }
          }
        }
      }
    }
  } else if let Some(first) = item.children.first() {
    // what the item begins with is written beside its marker, unless a blank
    // line puts it on a line of its own
    if !context.has_leading_blankline(first.span().start) {
      context.mark_marker_beside();
    }
  }
  // a list written beside the item's marker puts its first marker on the same
  // line, which then holds nothing but markers
  if has_list_beside_marker(item, context) {
    let marker = context.list_item_marker();
    if let Some(character) = marker.char {
      context.mark_bullets_beside(character, marker.bullets_beside);
    }
  }

  let text_indent = context.list_item_marker().text_indent;
  items.extend(
    context.with_content_pad_end(item.python_markdown_start, |context| match item.python_markdown_start {
      Some(start) if text_indent > 0 => gen_wide_marker_children(item, start, text_indent, context),
      _ => gen_task_list_marker_children(item.children, item.marker.as_ref(), context),
    }),
  );

  if let Some(first_sub_list) = item.sub_lists.first() {
    // an item with nothing of its own has its lists written beside its marker.
    // On a line of their own the marker would be left alone on one, where it
    // underlines a paragraph above it into a heading and can't be read as a
    // marker at all, since an item with nothing in it doesn't interrupt one
    if !item.children.is_empty() {
      items.extend(get_blank_lines(
        context.arena,
        context.get_leading_blank_lines(first_sub_list.span().start),
      ));
    }
    items.extend(gen_nodes(item.sub_lists, context));
  }

  items
}

fn gen_definition_list<'a>(definition_list: &DefinitionList<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  context.mark_in_list(|context| {
    let mut items = PrintItems::new(context.arena);

    for (index, child) in definition_list.children.iter().enumerate() {
      if index > 0 {
        items.extend(get_blank_lines(
          context.arena,
          context.get_leading_blank_lines(child.span().start),
        ));
      }

      items.extend(match child {
        Node::DefinitionListTitle(title) => gen_term(title, context),
        Node::DefinitionListDefinition(definition) => gen_definition(definition, context),
        _ => generate(child, context),
      });
    }

    items
  })
}

/// Every term of a definition list must be kept on its own line, otherwise it
/// stops being a definition list, so keep the line breaks found in the source
/// and never wrap the text.
fn gen_term<'a>(title: &DefinitionListTitle<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  let terms = title
    .children
    .split(|c| matches!(c, Node::SoftBreak(_) | Node::HardBreak(_)));

  for (index, term) in terms.enumerate() {
    if index > 0 {
      items.push_signal(Signal::NewLine);
    }
    items.extend(context.with_maybe_no_new_lines(|context| {
      context.with_no_text_wrap(|context| ir_helpers::with_no_new_lines(gen_nodes(term, context)))
    }));
  }

  items
}

fn gen_definition<'a>(definition: &DefinitionListDefinition<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  // a definition holding a block of Python-Markdown's written where
  // Python-Markdown starts its content is kept indented that way, the same as
  // a list item
  let indent_increment = match context.configuration.list_indent_kind {
    crate::configuration::ListIndentKind::CommonMark if !definition.uses_python_markdown_indent => 2,
    _ => 4,
  };

  context.indent_level += indent_increment;
  items.push_sc(sc!(":"));
  items.push_signal(Signal::SpaceIfNotTrailing);
  // the content of a definition is read from two columns past its marker
  let content = context.with_content_pad(indent_increment - 2, |context| {
    context.with_content_pad_end(definition.python_markdown_start, |context| {
      gen_nodes(definition.children, context)
    })
  });
  items.extend(with_indent_times(content, indent_increment));
  context.indent_level -= indent_increment;

  items
}

/// Generates the children of an item with a marker wider than the four
/// columns Python-Markdown starts its content at, where the children from
/// `start` on are read from that column: they're written there, and the ones
/// before them `text_indent` columns further over, where CommonMark starts the
/// content.
fn gen_wide_marker_children<'a>(
  item: &Item<'a>,
  start: usize,
  text_indent: u32,
  context: &mut Context<'a>,
) -> PrintItems<'a> {
  let split = item
    .children
    .iter()
    .position(|child| child.span().start >= start)
    .unwrap_or(item.children.len());
  let (text, rest) = item.children.split_at(split);
  let mut items = with_indent_times(
    gen_task_list_marker_children(text, item.marker.as_ref(), context),
    text_indent,
  );
  if let Some(first) = rest.first() {
    if !text.is_empty() {
      items.extend(get_blank_lines(context.arena, get_blank_lines_above(first, 0, context)));
    }
    items.extend(gen_nodes(rest, context));
  }
  items
}

fn gen_task_list_marker_children<'a>(
  children: &[Node<'a>],
  marker: Option<&TaskListMarker>,
  context: &mut Context<'a>,
) -> PrintItems<'a> {
  // the split below is only for the marker, and it would separate an ignore
  // comment from the node it applies to
  let Some(marker) = marker else {
    return gen_nodes(children, context);
  };
  let mut items = PrintItems::new(context.arena);
  // indent the children to beyond the task list marker
  let marker_indent = 4;
  context.task_list_text_indent += marker_indent;
  let indent_child_index_end = match children.first() {
    Some(first) if is_written_beside_task_list_marker(first, marker, context) => children
      .iter()
      .position(|c| {
        // only the text beside the marker is indented, as a block below it
        // indented that far would be read as more of the text
        !(matches!(c, Node::Paragraph(_)) || is_inline_node(c)) || context.has_leading_blankline(c.span().start)
      })
      .unwrap_or(children.len()),
    _ => 0,
  };
  items.extend(with_indent_times(
    gen_nodes(&children[..indent_child_index_end], context),
    marker_indent,
  ));
  context.task_list_text_indent -= marker_indent;

  // insert the remaining children without indent
  if indent_child_index_end > 0 && indent_child_index_end != children.len() {
    let first_remaining = &children[indent_child_index_end];
    items.extend(get_blank_lines(
      context.arena,
      get_blank_lines_above(first_remaining, 0, context),
    ));
    // the text written above is a paragraph that dashes directly below would
    // underline into a heading
    if !context.has_leading_blankline(first_remaining.span().start) {
      context.mark_after_paragraph();
    }
  }
  items.extend(gen_nodes(&children[indent_child_index_end..], context));
  items
}

/// Writes a task list marker, which `has_text_beside` says is followed by
/// text on its line.
fn gen_task_list_marker<'a>(
  marker: &TaskListMarker,
  has_text_beside: bool,
  context: &mut Context<'a>,
) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  // with nothing after it on its line, cmark-gfm reads the marker as the text
  // it is, which an `[X]` written as `[x]` would change
  let is_text = !has_text_beside && !has_space_after(marker, context);
  if marker.is_checked && is_text && context.file_text[marker.span.start..].starts_with("[X]") {
    items.push_sc(sc!("[X]"));
  } else if marker.is_checked {
    items.push_sc(sc!("[x]"));
  } else {
    items.push_sc(sc!("[ ]"));
  }

  items
}

/// Whether the node is written beside a task list marker, which begins a
/// paragraph: what follows the marker on its line is that paragraph's text,
/// the link reference definitions it begins with, or the header of a table or
/// the term of a definition list that the lines below it make of it. An html
/// comment there is the html block it starts.
///
/// A setext heading the item begins with is written beside the marker as
/// setext, whether its text was written there or on the line below a marker
/// with whitespace after it, unless a blank line separates them. An atx
/// heading there would be the task's text, and one written below the marker
/// would leave the marker alone on its line, which cmark-gfm doesn't read as
/// one. An atx heading below the marker stays there, since its text could
/// read as something else beside the marker (ex. a link reference
/// definition).
///
/// What's below a marker without whitespace after it stays below it.
/// cmark-gfm reads that marker as text without a checkbox, which the line
/// below goes on with.
fn is_written_beside_task_list_marker(node: &Node, marker: &TaskListMarker, context: &Context) -> bool {
  let start = node.span().start;
  let on_marker_line = is_on_marker_line(start, marker, context);
  let can_join = on_marker_line || has_space_after(marker, context);
  match node {
    Node::Paragraph(_) | Node::LinkReference(_) | Node::Table(_) | Node::DefinitionList(_) => can_join,
    Node::Heading(heading) => {
      heading.style == crate::parser::HeadingStyle::Setext && !context.has_leading_blankline(start) && can_join
    }
    Node::Html(html) if html.is_block => on_marker_line,
    node => is_inline_node(node),
  }
}

/// Whether what starts here is on the task list marker's line.
fn is_on_marker_line(start: usize, marker: &TaskListMarker, context: &Context) -> bool {
  !context.file_text[marker.span.end..start].contains(['\n', '\r'])
}

/// Whether the task list marker has whitespace after it on its line, which
/// cmark-gfm needs to read it as one.
fn has_space_after(marker: &TaskListMarker, context: &Context) -> bool {
  context.file_text[marker.span.end..].starts_with([' ', '\t'])
}

fn gen_horizontal_rule<'a>(rule: &HorizontalRule, position: NodePosition, context: &Context<'a>) -> PrintItems<'a> {
  // below an html block beside a task list marker, an unbroken run of dashes
  // the file had is the underline cmark-gfm reads it as, which is kept as it
  // was. No other break is written as one (ex. `- - -` is a break there)
  if position.after_task_list_html && rule.span.text(context.file_text).trim().bytes().all(|b| b == b'-') {
    return "---".into_print_items(context.arena);
  }
  // a break made of the same character as the marker beside it would read as
  // one long break instead (ex. `- ---`), and one made of dashes below a
  // paragraph would underline it into a heading
  let runs_together = |character| position.marker.is_some_and(|marker| marker.char == Some(character));
  let below_text = position.after_paragraph || position.after_task_list_html;
  let text = match context.configuration.thematic_break_kind {
    ThematicBreakKind::Dashes if runs_together('-') || below_text => "***",
    ThematicBreakKind::Dashes => "---",
    ThematicBreakKind::Asterisks if runs_together('*') => "---",
    ThematicBreakKind::Asterisks => "***",
    ThematicBreakKind::Underscores => "___",
  };
  text.into_print_items(context.arena)
}

/// Generates a hard break, which has no representation on a single line, so it
/// becomes a space where newlines are being forced off (ex. within an ATX
/// heading). Otherwise the marker it leaves behind would either escape the
/// character that followed it or be collapsed as extra whitespace.
fn gen_hard_break<'a>(hard_break: &HardBreak, position: NodePosition, context: &mut Context<'a>) -> PrintItems<'a> {
  /// The two spaces a double space hard break leaves behind, measured as zero
  /// columns because trailing whitespace isn't visible.
  const DOUBLE_SPACE: StringContainer = StringContainer::proc_macro_new_with_char_count("  ", 0);
  /// Stands in for the text a hard break writes, which is otherwise hidden
  /// within a condition where nothing rewriting the line can see it (ex. a
  /// block quote, which writes its markers in front of a line's text).
  const WRITES_TEXT: StringContainer = StringContainer::proc_macro_new_with_char_count("", 0);

  let hard_break = {
    let mut items = PrintItems::new(context.arena);
    // two spaces are only read as a break where there's text before them on
    // the line, so a backslash is written where there isn't -- a line holding
    // nothing but whitespace ends the paragraph rather than breaking a line
    // within it
    let writes_double_space = if context.is_preserving_decorations() {
      // the break is written as it was, since the delimiters that may sit
      // against it are being written as they were and are read by it
      !context.file_text[hard_break.span.start..].starts_with('\\')
    } else {
      // ignored text keeps a backslash it ends with as it was, which a
      // backslash written after it would escape rather than break the line.
      // The whitespace between them isn't written, so it doesn't keep them apart
      let follows_ignored_backslash = position.after_ignored_text
        && ends_with_unescaped_backslash(context.file_text[..hard_break.span.start].trim_end_matches([' ', '\t']));
      follows_ignored_backslash
        || context.configuration.hard_break_kind == HardBreakKind::DoubleSpace
          && !context.is_line_start(hard_break.span.start)
    };
    if writes_double_space {
      // the two spaces sit at the end of the line, where they take no visible
      // width, so they're written as zero columns to keep them out of the
      // decision of where the text before them wraps
      items.push_sc(&DOUBLE_SPACE);
    } else if position.after_bare_url && !is_backslash_against_text(hard_break, context.file_text) {
      // GitHub's autolinks read everything up to the next whitespace into the
      // url (ex. `https://a.b\` links to `https://a.b%5C`), so the url is kept
      // apart from the backslash. One written right against it already reads
      // that way and is kept as it was
      items.push_sc(sc!(" \\"));
    } else {
      items.push_sc(sc!("\\"));
    }
    items.push_signal(Signal::NewLine);
    items
  };
  let mut items = PrintItems::new(context.arena);
  items.push_sc(&WRITES_TEXT);
  items.push_condition(if_true_or(
    "hardBreakOrSpaceIfNewlinesDisabled",
    condition_resolvers::is_forcing_no_newlines(),
    space(context.arena),
    hard_break,
  ));
  items
}

fn gen_table<'a>(table: &Table<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  if context.configuration.table_skip_format {
    return gen_table_rows_as_written(table, context);
  }

  let padding = context.configuration.table_cell_padding;
  let arena = context.arena;
  let header = table
    .header
    .cells
    .iter()
    .map(|cell| get_generated_cell(cell, context))
    .collect_in::<BumpVec<_>>(arena.bump());
  let rows = table
    .rows
    .iter()
    .map(|row| {
      row
        .cells
        .iter()
        .map(|cell| get_generated_cell(cell, context))
        .collect_in::<BumpVec<_>>(arena.bump())
    })
    .collect_in::<BumpVec<_>>(arena.bump());
  // only a cell that's aligned is written out to the width of its column, so
  // any other padding leaves the cells of a column no width to be written to
  let column_widths = match padding {
    TableCellPadding::Align => Some(get_column_widths(
      &header,
      &rows,
      table.column_alignment,
      context.configuration.table_min_column_width as usize,
    )),
    TableCellPadding::Space | TableCellPadding::None => None,
  };
  let column_widths = column_widths.as_deref();
  let mut items = PrintItems::new(context.arena);

  items.extend(get_row_items(
    context.arena,
    header,
    column_widths,
    table.column_alignment,
    padding,
  ));
  items.push_signal(Signal::NewLine);
  items.extend(get_divider_row(
    context.arena,
    column_widths,
    table.column_alignment,
    padding,
  ));

  for row in rows {
    items.push_signal(Signal::NewLine);
    items.extend(get_row_items(
      context.arena,
      row,
      column_widths,
      table.column_alignment,
      padding,
    ));
  }

  return items;

  fn get_divider_row<'a>(
    arena: &'a Arena,
    column_widths: Option<&[usize]>,
    column_alignments: &[ColumnAlignment],
    padding: TableCellPadding,
  ) -> PrintItems<'a> {
    let mut items = PrintItems::new(arena);
    for (i, column_alignment) in column_alignments.iter().enumerate() {
      items.extend(get_cell_start(arena, i == 0, padding));

      let column_alignment_props = get_column_alignment_properties(*column_alignment);
      // a column that isn't written out to a width gets the one dash a
      // delimiter row needs to be read as one
      let dashes_count = get_column_width(column_widths, i)
        .map(|column_width| column_width - column_alignment_props.count())
        .unwrap_or(1);

      if column_alignment_props.has_left_colon {
        items.push_sc(sc!(":"));
      }
      items.push_str_runtime_width_computed(alloc_repeated(arena, '-', dashes_count));
      if column_alignment_props.has_right_colon {
        items.push_sc(sc!(":"));
      }

      items.extend(get_cell_end(
        arena,
        CellEndOptions {
          padding,
          is_blank: false,
          ends_with_escape: false,
        },
      ));
    }

    ir_helpers::with_no_new_lines(items)
  }

  fn get_row_items<'a>(
    arena: &'a Arena,
    row_cells: BumpVec<'a, GeneratedCell<'a>>,
    column_widths: Option<&[usize]>,
    column_alignments: &[ColumnAlignment],
    padding: TableCellPadding,
  ) -> PrintItems<'a> {
    let mut items = PrintItems::new(arena);
    for (i, cell) in row_cells.into_iter().enumerate() {
      let column_alignment = column_alignments.get(i).copied().unwrap_or(ColumnAlignment::None);
      let difference = get_column_width(column_widths, i)
        .map(|width| width - cell.width)
        .unwrap_or(0);
      // a cell with no text that isn't padded out to a width is left the one
      // space between its pipes rather than a space for each side of it
      let is_blank = cell.width == 0 && difference == 0;
      items.extend(get_cell_start(arena, i == 0, padding));

      if difference > 0 {
        match column_alignment {
          ColumnAlignment::None | ColumnAlignment::Left => {}
          ColumnAlignment::Center => {
            if difference > 1 {
              items.push_str_runtime_width_computed(alloc_repeated(
                arena,
                ' ',
                (difference as f32 / 2_f32).floor() as usize,
              ))
            }
          }
          ColumnAlignment::Right => {
            items.push_str_runtime_width_computed(alloc_repeated(arena, ' ', difference));
          }
        }
      }

      items.extend(cell.items);

      if difference > 0 {
        match column_alignment {
          ColumnAlignment::None | ColumnAlignment::Left => {
            items.push_str_runtime_width_computed(alloc_repeated(arena, ' ', difference));
          }
          ColumnAlignment::Center => items.push_str_runtime_width_computed(alloc_repeated(
            arena,
            ' ',
            (difference as f32 / 2_f32).ceil() as usize,
          )),
          ColumnAlignment::Right => {}
        }
      }

      items.extend(get_cell_end(
        arena,
        CellEndOptions {
          padding,
          is_blank,
          ends_with_escape: cell.ends_with_escape,
        },
      ));
    }

    ir_helpers::with_no_new_lines(items)
  }

  /// The width the cell of the column is written out to, which a column has
  /// only where the cells are aligned, and only for as many columns as the
  /// delimiter row gave the table -- a cell written past the last of them is
  /// no part of any column.
  fn get_column_width(column_widths: Option<&[usize]>, index: usize) -> Option<usize> {
    column_widths?.get(index).copied()
  }

  /// Writes the pipe a cell begins with, which for any cell but the first of a
  /// row is the one the cell before it ended with.
  fn get_cell_start<'a>(arena: &'a Arena, is_first: bool, padding: TableCellPadding) -> PrintItems<'a> {
    let mut items = PrintItems::new(arena);
    if is_first {
      items.push_sc(sc!("|"));
    }
    if padding != TableCellPadding::None {
      items.push_space();
    }
    items
  }

  struct CellEndOptions {
    padding: TableCellPadding,
    /// Whether the cell has no text and isn't padded out to a width.
    is_blank: bool,
    /// Whether the cell's text ends with a backslash that escapes what's
    /// written after it.
    ends_with_escape: bool,
  }

  /// Writes the pipe a cell ends with.
  ///
  /// A blank cell gets no space before the pipe, since the space it began with
  /// already separates its pipes. Text that ends with a backslash keeps a space
  /// after it however the cells are padded, since the backslash would otherwise
  /// escape that pipe and read the cell into the one beside it.
  fn get_cell_end<'a>(arena: &'a Arena, options: CellEndOptions) -> PrintItems<'a> {
    let CellEndOptions {
      padding,
      is_blank,
      ends_with_escape,
    } = options;
    let mut items = PrintItems::new(arena);
    if (padding != TableCellPadding::None && !is_blank) || ends_with_escape {
      items.push_space();
    }
    items.push_sc(sc!("|"));
    items
  }

  fn get_column_widths(
    header: &[GeneratedCell],
    rows: &[BumpVec<GeneratedCell>],
    column_alignments: &[ColumnAlignment],
    min_column_width: usize,
  ) -> Vec<usize> {
    let mut column_widths = Vec::with_capacity(column_alignments.len());
    for (i, column_alignment) in column_alignments.iter().enumerate() {
      // + 1 in order to have at least one dash
      let delimiter_width = get_column_alignment_properties(*column_alignment).count() + 1;
      let mut max_width = std::cmp::max(delimiter_width, min_column_width);

      if let Some(cell) = header.get(i) {
        max_width = std::cmp::max(max_width, cell.width);
      }

      for row in rows.iter() {
        if let Some(cell) = row.get(i) {
          max_width = std::cmp::max(max_width, cell.width);
        }
      }

      column_widths.push(max_width);
    }
    column_widths
  }

  struct ColumnAlignmentProperties {
    has_left_colon: bool,
    has_right_colon: bool,
  }

  impl ColumnAlignmentProperties {
    pub fn count(&self) -> usize {
      (if self.has_left_colon { 1 } else { 0 }) + (if self.has_right_colon { 1 } else { 0 })
    }
  }

  fn get_column_alignment_properties(column_alignment: ColumnAlignment) -> ColumnAlignmentProperties {
    let has_left_colon = column_alignment == ColumnAlignment::Left || column_alignment == ColumnAlignment::Center;
    let has_right_colon = column_alignment == ColumnAlignment::Right || column_alignment == ColumnAlignment::Center;
    ColumnAlignmentProperties {
      has_left_colon,
      has_right_colon,
    }
  }

  fn get_generated_cell<'a>(cell: &TableCell<'a>, context: &mut Context<'a>) -> GeneratedCell<'a> {
    let (items, cloned_items) = clone_items(gen_table_cell(cell, context));
    // printing a cell on its own sets up a printer for the whole file so far,
    // so the text of one that holds nothing but text is read out of it instead
    let text = match get_plain_items_text(&cloned_items) {
      Some(text) => {
        debug_assert_eq!(text, get_items_text(cloned_items));
        text
      }
      None => get_items_text(cloned_items),
    };
    GeneratedCell {
      items,
      width: text_width(text.as_str()),
      ends_with_escape: ends_with_escape(&text),
    }
  }

  /// Whether the text ends with a backslash that escapes whatever is written
  /// after it, which is when the backslashes it ends with are odd in number --
  /// an even number of them is a run of escaped backslashes.
  fn ends_with_escape(text: &str) -> bool {
    (text.len() - text.trim_end_matches('\\').len()) % 2 == 1
  }
}

/// The text of a table's cell, ready to be written out beside the others.
struct GeneratedCell<'a> {
  items: PrintItems<'a>,
  /// The columns the text takes up on a line.
  width: usize,
  ends_with_escape: bool,
}

/// Writes out the rows of a table as they were written in the file, leaving
/// the cells unaligned.
///
/// A row is always a single line, so what the printer writes at the start of
/// one itself -- the indentation and the block quote markers -- is dropped
/// from the text of the file, as is the whitespace at the end of a line, which
/// says nothing within a table.
fn gen_table_rows_as_written<'a>(table: &Table<'a>, context: &Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);
  // a line ending may be in either of its forms, so split on both characters
  // and skip the empty text a carriage return and line feed pair leaves behind
  let mut lines = table
    .span
    .text(context.file_text)
    .split(['\r', '\n'])
    .filter(|line| !line.is_empty());
  if let Some(line) = lines.next() {
    items.extend(gen_text_with_tabs(context.arena, line.trim_end_matches(SPACES)));
  }
  for line in lines {
    items.push_signal(Signal::NewLine);
    let line = strip_block_quote_markers(line, context);
    items.extend(gen_text_with_tabs(context.arena, line.trim_end_matches(SPACES)));
  }
  items
}

fn gen_table_cell<'a>(table_cell: &TableCell<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  context.with_maybe_no_new_lines(|context| gen_nodes(table_cell.children, context))
}

fn gen_metadata_block<'a>(node: &MetadataBlock<'a>, context: &mut Context<'a>) -> PrintItems<'a> {
  let mut items = PrintItems::new(context.arena);

  let delimiter = match node.kind {
    MetadataBlockKind::YamlStyle => sc!("---"),
    MetadataBlockKind::PlusesStyle => sc!("+++"),
  };

  items.push_sc(delimiter);
  items.push_signal(Signal::NewLine);
  match node.kind {
    MetadataBlockKind::YamlStyle => {
      let formatted = Some(node.span)
        .filter(|span| !context.configuration.front_matter_skip_format && context.is_in_code_block_range(*span))
        .and_then(|_| context.format_text("yaml", node.text).ok().flatten());
      let text = match formatted {
        Some(text) => context.alloc_str(&trim_line_ends(text.trim_end_matches(WHITESPACE))),
        None => context.alloc_cow_str(trim_line_ends(node.text.trim_end_matches(WHITESPACE))),
      };
      items.extend(ir_helpers::gen_from_string(context.arena, text));
    }
    MetadataBlockKind::PlusesStyle => {
      items.extend(ir_helpers::gen_from_raw_string(
        context.arena,
        context.alloc_cow_str(trim_line_ends(node.text.trim_end_matches(WHITESPACE))),
      ));
    }
  }
  items.push_signal(Signal::NewLine);
  items.push_sc(delimiter);

  items
}

fn clone_items<'a>(items: PrintItems<'a>) -> (PrintItems<'a>, PrintItems<'a>) {
  // todo: something in the core library? This is weird
  let arena = items.arena();
  let rc_path = items.into_rc_path();
  let mut items1 = PrintItems::new(arena);
  let mut items2 = PrintItems::new(arena);
  items1.push_optional_path(rc_path);
  items2.push_optional_path(rc_path);
  (items1, items2)
}

/// The text [`get_items_text`] gives for the items when they're nothing but
/// text, which is read out of them without printing them. Anything whose text
/// depends on where it's printed (ex. a condition) gives `None`.
fn get_plain_items_text(items: &PrintItems) -> Option<String> {
  let mut text = String::new();
  let mut iterators = vec![items.iter()];
  while let Some(mut iterator) = iterators.pop() {
    while let Some(item) = iterator.next() {
      match item {
        PrintItem::String(string) => text.push_str(string.text),
        // newlines are turned off, so a place a line could break at is
        // written as what it is on a single line
        PrintItem::Signal(Signal::SpaceOrNewLine) => text.push(' '),
        // and the groups that keep lines together only matter where they break
        PrintItem::Signal(Signal::PossibleNewLine | Signal::StartNewLineGroup | Signal::FinishNewLineGroup)
        | PrintItem::Info(_)
        | PrintItem::Anchor(_) => {}
        PrintItem::RcPath(path) => {
          iterators.push(iterator);
          iterators.push(PrintItemsIterator::new(path));
          break;
        }
        _ => return None,
      }
    }
  }
  Some(text)
}

fn get_items_text<'a>(items: PrintItems<'a>) -> String {
  print(
    ir_helpers::with_no_new_lines(items),
    PrintOptions {
      indent_width: 0,
      max_width: u32::MAX,
      use_tabs: false,
      new_line_text: "",
      output_capacity: 0,
    },
  )
}

fn measure_longest_line_width<'a>(items: PrintItems<'a>, max_width: u32) -> usize {
  let rendered = print(
    items,
    PrintOptions {
      indent_width: 0,
      max_width,
      use_tabs: false,
      new_line_text: "\n",
      output_capacity: 0,
    },
  );
  // trailing whitespace isn't visible, so ignore it when measuring
  // (ex. the two spaces of a hard break)
  rendered
    .lines()
    .map(|line| text_width(line.trim_end_matches(WHITESPACE)))
    .max()
    .unwrap_or(0)
}

/// The number of blank lines to write above `node`, which is at least
/// `minimum` and otherwise however many were written above it.
///
/// A heading takes the configured number instead, except within a list, where
/// one drawn up against the block above it is left there to keep the list tight.
fn get_blank_lines_above(node: &Node, minimum: u32, context: &Context) -> u32 {
  let written_or_minimum = std::cmp::max(context.get_leading_blank_lines(node.span().start), minimum);
  match (node, context.configuration.heading_blank_lines_above) {
    // everywhere but within a list the minimum is one, so the only heading this
    // leaves out is one drawn up against the block above it in a tight list
    (Node::Heading(_), Some(count)) if written_or_minimum > 0 => count,
    _ => written_or_minimum,
  }
}

/// Ends the current line and writes `count` blank lines below it.
fn get_blank_lines<'a>(arena: &'a Arena, count: u32) -> PrintItems<'a> {
  let mut items = PrintItems::new(arena);
  for _ in 0..count + 1 {
    items.push_signal(Signal::NewLine);
  }
  items
}

/// Whether a sentence ends between the two nodes, which is where a line break
/// is written when text is wrapped by sentence.
fn sentence_ends_between(last_node: &Node, node: &Node, context: &Context) -> bool {
  context.configuration.text_wrap == TextWrap::Sentence
    && last_node.ends_sentence()
    && node.starts_sentence()
    // a break writes the node at the start of a line, where a marker fuses with
    // whatever is drawn up beside it into a list of its own
    && !node.starts_with_list_word()
}

/// Whether the node would start a block of its own, or turn the line above it
/// into one, if it were moved to the start of a line by wrapping.
fn starts_block_at_line_start(node: &Node, context: &Context) -> bool {
  // the line the node begins can run on past the end of it, since a line break
  // within a block is written as a break of its own
  let span = node.span();
  let following_text = context.text_from(span.start, span.end);
  node.starts_block_at_line_start(following_text, text_can_be_wrapped_away(context))
    || matches!(node, Node::Text(text) if starts_python_markdown_block_at_line_start(text.text, context))
}

/// Whether the text would start one of Python-Markdown's blocks (ex. `!!! note`)
/// if it were moved to the start of a line, where those blocks are read.
fn starts_python_markdown_block_at_line_start(text: &str, context: &Context) -> bool {
  context.configuration.python_markdown_blocks && starts_python_markdown_block(text)
}

/// Whether the node is text that ends with the marker of one of
/// Python-Markdown's blocks on its own (ex. `!!!`), which the text after it
/// can't be drawn up beside.
fn ends_with_python_markdown_marker(node: &Node, context: &Context) -> bool {
  context.configuration.python_markdown_blocks
    && matches!(node, Node::Text(text) if is_python_markdown_marker(text.text.rsplit([' ', '\t']).next().unwrap_or("")))
}

/// Whether the text holds the marker of one of Python-Markdown's blocks (ex.
/// `!!!`) followed by whitespace other than a single space, which keeps what
/// follows from being read as the rest of a header.
fn has_widely_spaced_marker(text: &str) -> bool {
  let bytes = text.as_bytes();
  [b"!!!", b"???"].iter().any(|marker| {
    memchr::memmem::find_iter(bytes, marker).any(|start| {
      let mut end = start + marker.len();
      if bytes.get(end) == Some(&b'+') && marker[0] == b'?' {
        end += 1;
      }
      let is_word_start = start == 0 || matches!(bytes[start - 1], b' ' | b'\t');
      let whitespace = &bytes[end..bytes.len().min(end + 2)];
      is_word_start && matches!(whitespace, [b'\t', ..] | [b' ', b' ' | b'\t'])
    })
  })
}

/// Whether the word is the marker of one of Python-Markdown's blocks that
/// can be followed by a single space (ex. `!!!`), so that what follows it
/// would be read differently were the whitespace after it written as one.
fn is_python_markdown_marker(word: &str) -> bool {
  matches!(word, "!!!" | "???" | "???+")
}

/// Whether the text after a word can be written on the line below it, which is
/// what would leave the word by itself at the start of a line.
///
/// Wrapping moves whatever doesn't fit; a sentence break moves whatever follows
/// the sentence. Either way the word can be left where a block begins, so the
/// checks that keep it off one read the word on its own rather than the line
/// the file happened to write it on.
fn text_can_be_wrapped_away(context: &Context) -> bool {
  wraps_at_the_line_width(context)
    || (context.configuration.text_wrap == TextWrap::Sentence && !context.is_text_wrap_disabled())
}

/// Whether a line that runs past the line width is broken up, which is what
/// the printer is left to decide the line breaks of.
fn wraps_at_the_line_width(context: &Context) -> bool {
  matches!(
    context.configuration.text_wrap,
    TextWrap::Always | TextWrap::MaintainAndWrap
  ) && !context.is_text_wrap_disabled()
}

/// Whether a space written within text can be written as a line break, which
/// is when [`get_space_or_newline_based_on_config`] gives anything but a space.
fn breaks_lines_at_spaces(context: &Context) -> bool {
  !context.is_text_wrap_disabled()
    && matches!(
      context.configuration.text_wrap,
      TextWrap::Always | TextWrap::MaintainAndWrap | TextWrap::Sentence
    )
}

/// The words of the text with a single space between each, which is how they
/// read with every space between them written as a space.
fn join_words<'a>(text: &'a str, bump: &'a bumpalo::Bump) -> &'a str {
  // memmem rather than `str::contains`, which only has a SIMD path for short
  // needles on x86_64, so is slow in wasm
  if !text.starts_with(' ') && !text.ends_with(' ') && DOUBLE_SPACE.find(text.as_bytes()).is_none() {
    return text;
  }
  let mut joined = bumpalo::collections::String::with_capacity_in(text.len(), bump);
  for word in text.split(' ').filter(|word| !word.is_empty()) {
    if !joined.is_empty() {
      joined.push(' ');
    }
    joined.push_str(word);
  }
  joined.into_bump_str()
}

fn get_space_or_newline_based_on_config<'a>(context: &Context<'a>, ends_sentence: bool) -> PrintItems<'a> {
  if context.is_text_wrap_disabled() {
    return space(context.arena);
  }
  match context.configuration.text_wrap {
    // the space was written within a line, so it's somewhere the printer may
    // break the line even where the breaks that were written are kept
    TextWrap::Always | TextWrap::MaintainAndWrap => Signal::SpaceOrNewLine.into_print_items(context.arena),
    TextWrap::Sentence if ends_sentence => new_line_or_space_if_newlines_disabled(context.arena),
    TextWrap::Sentence | TextWrap::Never | TextWrap::Maintain => space(context.arena),
  }
}

/// A line break, written as nothing where newlines are being forced off
/// (ex. within a heading).
///
/// This is what separates the sentences of a script written without spaces
/// between its words, where a line break reads as nothing and a space would
/// read as a space that wasn't written.
fn new_line_or_nothing_if_newlines_disabled<'a>(arena: &'a Arena) -> PrintItems<'a> {
  if_true_or(
    "newLineIfNewlinesEnabled",
    condition_resolvers::is_forcing_no_newlines(),
    PrintItems::new(arena),
    Signal::NewLine.into_print_items(arena),
  )
  .into_print_items(arena)
}

/// A line break, written as a space where newlines are being forced off
/// (ex. within a heading).
fn new_line_or_space_if_newlines_disabled<'a>(arena: &'a Arena) -> PrintItems<'a> {
  if_true_or(
    "newLineOrSpaceIfNewlinesDisabled",
    condition_resolvers::is_forcing_no_newlines(),
    space(arena),
    Signal::NewLine.into_print_items(arena),
  )
  .into_print_items(arena)
}

fn space<'a>(arena: &'a Arena) -> PrintItems<'a> {
  let mut items = PrintItems::new(arena);
  items.push_space();
  items
}

/// Whether the two nodes can be written directly beside each other without
/// what they're written with running together into something else (ex. the
/// `]` of one link meeting the `[` of the next and reading as a reference).
///
/// Only the characters actually written count here, rather than the ones a
/// reader sees: it's the delimiters that would end up side by side.
fn can_be_written_beside(last_node: &Node, node: &Node, file_text: &str) -> bool {
  let last = last_node.span().text(file_text).chars().last();
  let next = node.span().text(file_text).chars().next();
  if matches!((last, next), (Some(last), Some(next)) if last.is_ascii_punctuation() && next.is_ascii_punctuation()) {
    return false;
  }
  keeps_its_delimiters(last_node, file_text) && keeps_its_delimiters(node, file_text)
}

/// Whether the node's delimiters would still read as delimiters with the
/// whitespace beside it taken away.
fn keeps_its_delimiters(node: &Node, file_text: &str) -> bool {
  match node {
    Node::TextDecoration(decoration) => decoration_keeps_its_delimiters(decoration, file_text),
    _ => true,
  }
}

/// Whether the decoration's delimiters would still read as delimiters with the
/// whitespace beside it taken away.
///
/// Which characters sit on either side of a delimiter is what decides whether
/// it reads as one, so the text it holds has to begin and end with a word
/// character, and nothing written against it from outside may be read as part
/// of its delimiters.
fn decoration_keeps_its_delimiters(decoration: &TextDecoration, file_text: &str) -> bool {
  // it has to be text that's written against the delimiter: anything with
  // delimiters of its own there (ex. a code span's backticks, or a decoration
  // nested at the edge) is read together with it rather than beside it
  let holds_a_word = |node: Option<&Node>, character: fn(&str) -> Option<char>| match node {
    Some(Node::Text(text)) => character(text.text).is_some_and(char::is_alphanumeric),
    _ => false,
  };
  // a delimiter character written against the run lengthens it, and how long
  // the runs on either side of the text are is what pairs them up
  let is_delimiter = |character: Option<char>| matches!(character, Some('*') | Some('_') | Some('~'));
  holds_a_word(decoration.children.first(), |text| text.chars().next())
    && holds_a_word(decoration.children.last(), last_unescaped_char)
    && !is_delimiter(file_text[..decoration.span.start].chars().next_back())
    && !is_delimiter(file_text[decoration.span.end..].chars().next())
    && !holds_the_same_kind(decoration.children, decoration.kind)
}

/// Whether a decoration of the same kind is written within these nodes, whose
/// delimiter would be the same character as the one around them and so would
/// be paired up with it rather than read on its own.
fn holds_the_same_kind(nodes: &[Node], kind: TextDecorationKind) -> bool {
  nodes.iter().any(|node| match node {
    Node::TextDecoration(decoration) => decoration.kind == kind || holds_the_same_kind(decoration.children, kind),
    _ => false,
  })
}

/// What takes the place of a line break that falls between two characters of
/// a script written without spaces between its words, where the break isn't
/// rendered as a space and so is dropped rather than turned into one.
///
/// Unless `wrapUnspacedScripts` is on the break is kept where it was written,
/// whatever the wrap mode. Chromium and WebKit render it as a space where the
/// spec and Firefox render nothing, so moving or dropping it would change what
/// those readers see, the same as writing a new one would.
fn get_unspaced_script_newline_wrapping<'a>(
  context: &Context<'a>,
  ends_sentence: bool,
  can_break: bool,
) -> PrintItems<'a> {
  if !context.configuration.wrap_unspaced_scripts {
    // where newlines are being forced off (ex. within a heading) the printer
    // drops this one, which is what should take the place of a break that read
    // as nothing anyway
    return Signal::NewLine.into_print_items(context.arena);
  }
  match context.configuration.text_wrap {
    // the line may still be broken where it was, since the break isn't read
    // as anything either way, as long as breaking there is allowed
    TextWrap::Always if !context.is_text_wrap_disabled() => {
      if can_break {
        Signal::PossibleNewLine.into_print_items(context.arena)
      } else {
        PrintItems::new(context.arena)
      }
    }
    // the break stands for nothing, so it is dropped rather than written as
    // the space an end of sentence takes where newlines are forced off
    TextWrap::Sentence if ends_sentence && !context.is_text_wrap_disabled() => {
      new_line_or_nothing_if_newlines_disabled(context.arena)
    }
    TextWrap::Always | TextWrap::Never | TextWrap::Sentence => PrintItems::new(context.arena),
    // where newlines are being forced off (ex. within a heading) the printer
    // drops this one, which is what should take the place of a break that read
    // as nothing anyway
    TextWrap::Maintain | TextWrap::MaintainAndWrap => Signal::NewLine.into_print_items(context.arena),
  }
}

fn get_newline_wrapping_based_on_config<'a>(context: &Context<'a>, ends_sentence: bool) -> PrintItems<'a> {
  if context.is_text_wrap_disabled() {
    // ex. within a link, whose text is moved onto a single line when text is
    // being wrapped, but keeps the line breaks it has when text is maintained
    return match context.configuration.text_wrap {
      TextWrap::Always | TextWrap::Never | TextWrap::Sentence => space(context.arena),
      TextWrap::Maintain | TextWrap::MaintainAndWrap => new_line_or_space(context),
    };
  }
  match context.configuration.text_wrap {
    TextWrap::Always => Signal::SpaceOrNewLine.into_print_items(context.arena),
    TextWrap::Never => space(context.arena),
    // the break the file has is only kept where the sentence it follows ends,
    // which is what draws the rest of the sentence back onto one line
    TextWrap::Sentence if ends_sentence => new_line_or_space_if_newlines_disabled(context.arena),
    TextWrap::Sentence => space(context.arena),
    // a line break can't be written where newlines are being forced off
    // (ex. within a heading), where it stands for the space between the words
    // it separated
    TextWrap::Maintain | TextWrap::MaintainAndWrap => new_line_or_space(context),
  }
}

/// A line break, written as a space where newlines may be forced off.
fn new_line_or_space<'a>(context: &Context<'a>) -> PrintItems<'a> {
  if context.may_force_no_new_lines_count > 0 {
    new_line_or_space_if_newlines_disabled(context.arena)
  } else {
    Signal::NewLine.into_print_items(context.arena)
  }
}

/// The largest number an ordered list item can be marked with, as CommonMark
/// allows a marker no more than nine digits.
const MAX_LIST_NUMBER: u64 = 999_999_999;

/// The number the item was marked with in the file.
fn written_list_number(item: &Node, context: &Context) -> Option<u64> {
  match item {
    Node::Item(item) => item
      .marker_span
      .text(context.file_text)
      .trim_end_matches(['.', ')'])
      .parse()
      .ok(),
    _ => None,
  }
}

/// Whether the list's first two items are both marked with 1.
fn is_all_ones_list(list: &List, context: &Context) -> bool {
  list.start_index == Some(1)
    && matches!(
      list.children.get(1),
      Some(Node::Item(item)) if item.marker_span.text(context.file_text).starts_with('1')
    )
}

/// Whether the node ends with a bare url, which GitHub's autolink extension
/// carries on through whatever is written against it up to the next
/// whitespace -- including the delimiters that close a decoration around it.
fn ends_with_bare_url(node: &Node) -> bool {
  match node {
    Node::Text(text) => trailing_bare_url_domain(text.text).is_some(),
    Node::TextDecoration(decoration) => decoration.children.last().is_some_and(ends_with_bare_url),
    _ => false,
  }
}

/// Whether the text ends with a bare url GitHub autolinks whose domain runs to
/// the end of it, with no path, query, fragment or port after it -- an
/// underscore written there would be read into the domain.
fn text_ends_with_bare_domain(text: &str) -> bool {
  trailing_bare_url_domain(text).is_some_and(|domain| {
    domain
      .chars()
      .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_'))
  })
}

/// The bare url GitHub autolinks that runs to the end of the text, from its
/// domain on. That's the first url in the last word of the text, which is one
/// starting with `http://`, `https://` or `ftp://` after anything but a letter,
/// or with `www.` after whitespace or one of `*_~(`.
fn trailing_bare_url_domain(text: &str) -> Option<&str> {
  // an autolink ends at whitespace or a `<`
  let word = text
    .rsplit_once(|c: char| c.is_whitespace() || c == '<')
    .map_or(text, |(_, word)| word);
  // the start of each url along with the start of its domain
  let scheme = SCHEME_SEPARATOR.find_iter(word.as_bytes()).find_map(|index| {
    let before = &word[..index];
    let scheme = &before[before.trim_end_matches(|c: char| c.is_ascii_alphabetic()).len()..];
    ["http", "https", "ftp"]
      .iter()
      .any(|name| scheme.eq_ignore_ascii_case(name))
      .then_some((index - scheme.len(), index + "://".len()))
  });
  let www = WWW
    .find_iter(word.as_bytes())
    .find(|index| *index == 0 || word[..*index].ends_with(['*', '_', '~', '(']))
    .map(|index| (index, index));
  let (_, domain) = scheme.into_iter().chain(www).min()?;
  Some(&word[domain..])
}

// substring searches, built once rather than on each search, as building one
// costs more than searching a short text
static DOUBLE_SPACE: LazyLock<memchr::memmem::Finder<'static>> = LazyLock::new(|| memchr::memmem::Finder::new("  "));
static SCHEME_SEPARATOR: LazyLock<memchr::memmem::Finder<'static>> =
  LazyLock::new(|| memchr::memmem::Finder::new("://"));
static WWW: LazyLock<memchr::memmem::Finder<'static>> = LazyLock::new(|| memchr::memmem::Finder::new("www."));

/// Allocates the character repeated `count` times in the arena.
fn alloc_repeated(arena: &Arena, character: char, count: usize) -> &str {
  let mut text = bumpalo::collections::String::with_capacity_in(count * character.len_utf8(), arena.bump());
  for _ in 0..count {
    text.push(character);
  }
  text.into_bump_str()
}

/// Whether the hard break is a backslash written right against the text
/// before it.
fn is_backslash_against_text(hard_break: &HardBreak, file_text: &str) -> bool {
  file_text[hard_break.span.start..].starts_with('\\') && !file_text[..hard_break.span.start].ends_with([' ', '\t'])
}

/// Whether the text ends with a backslash that isn't escaped by another.
fn ends_with_unescaped_backslash(text: &str) -> bool {
  (text.len() - text.trim_end_matches('\\').len()) % 2 == 1
}

#[cfg(test)]
mod tests {
  use super::format_raw_link_destination;

  #[test]
  fn formats_raw_link_destination_keeping_its_escapes() {
    // the caller decides what an empty destination gets written as
    assert_eq!(format_raw_link_destination("<>"), "");
    assert_eq!(format_raw_link_destination(""), "");
    assert_eq!(format_raw_link_destination("<foo bar>"), "<foo bar>");
    assert_eq!(format_raw_link_destination(r"foo\_bar"), r"foo\_bar");
    assert_eq!(format_raw_link_destination("x?a=1&amp;b=2"), "x?a=1&amp;b=2");
    assert_eq!(format_raw_link_destination(r"x?a=1\&amp;b=2"), r"x?a=1\&amp;b=2");
    // the parentheses escapes follow the form that gets written here
    assert_eq!(format_raw_link_destination(r"foo\(bar"), "<foo(bar>");
    assert_eq!(format_raw_link_destination(r"a\(b)c"), "a(b)c");
    assert_eq!(format_raw_link_destination(r"foo\(bar\)baz"), "foo(bar)baz");
    assert_eq!(format_raw_link_destination(r"<foo\\(bar>"), r"<foo\\(bar>");
    // ...but pointy brackets do
    assert_eq!(format_raw_link_destination(r"a>b\(c"), r"<a\>b(c>");
    assert_eq!(format_raw_link_destination(r"<a\> b>"), r"<a\> b>");
    // a trailing backslash would escape the closing pointy bracket
    assert_eq!(format_raw_link_destination("<foo bar\\\\>"), r"<foo bar\\>");
    assert_eq!(format_raw_link_destination("foo bar\\"), r"<foo bar\\>");
  }
}
