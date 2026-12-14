//! Block parsing, the first of the parser's two phases.
//!
//! A markdown document is a tree of blocks whose structure is decided entirely
//! by what prefixes each line, so this works line by line: it recognizes which
//! block a line starts, gathers up the lines that belong to it, strips off the
//! prefix the block contributes and recurses on what's left. Leaf blocks hand
//! the lines they gathered to [`super::inline`] to be turned into inline nodes.

use dprint_core::formatting::bumpalo::collections::Vec as BumpVec;
use dprint_core::formatting::bumpalo::Bump;

use super::ast::*;
use super::inline::parse_inlines;
use super::inline::InlineContext;
use super::inline::InlineText;
use super::links;
use super::source::join_lines;
use super::source::ContentLine;
use super::source::SPACES;

/// The indentation at which a line becomes an indented code block.
const CODE_INDENT: usize = 4;

/// The most containers that may be written one within another.
///
/// Nothing written by hand comes near this. The limit is here because reading
/// a container and writing it back out each take a frame of the stack per
/// level, so a file made of nothing but markers would otherwise run the stack
/// out and take the process down with it.
pub const MAX_NESTING: usize = 64;

pub struct BlockParser<'a, 'c> {
  pub source: &'a str,
  pub context: &'c InlineContext<'a>,
  /// How many containers the blocks being read are written within.
  pub depth: std::cell::Cell<usize>,
  /// Whether a container was written deeper than [`MAX_NESTING`], which leaves
  /// what was read of the document incomplete.
  pub too_deep: std::cell::Cell<bool>,
  /// Whether to read the blocks of Python-Markdown's extensions (ex. an
  /// admonition) that hold content indented beneath a header line.
  pub python_markdown_blocks: bool,
}

impl<'a, 'c> BlockParser<'a, 'c> {
  pub fn parse_blocks(&self, lines: &[ContentLine<'a>]) -> BumpVec<'a, Node<'a>> {
    self.parse_container_blocks(lines, 0).0
  }

  /// Parses the blocks of a container's content, where `header_indent` is how
  /// far past the start of the lines Python-Markdown starts the content (see
  /// [`python_markdown_content_column`]). Also returns where the content starts
  /// being read from that column (see [`Item::python_markdown_start`]).
  fn parse_container_blocks(
    &self,
    lines: &[ContentLine<'a>],
    header_indent: usize,
  ) -> (BumpVec<'a, Node<'a>>, Option<usize>) {
    let depth = self.depth.get() + 1;
    if depth > MAX_NESTING {
      self.too_deep.set(true);
      return (BumpVec::new_in(self.context.bump), None);
    }
    self.depth.set(depth);
    let mut nodes = take_nodes();
    let python_markdown_start = self.parse_blocks_into(lines, header_indent, &mut nodes);
    self.depth.set(depth - 1);
    (finish_nodes(nodes, self.context.bump), python_markdown_start)
  }

  fn parse_blocks_into(
    &self,
    lines: &[ContentLine<'a>],
    header_indent: usize,
    nodes: &mut Vec<Node<'a>>,
  ) -> Option<usize> {
    let mut index = 0;
    while index < lines.len() {
      if lines[index].is_blank() {
        index += 1;
        continue;
      }
      // a block of Python-Markdown's written where Python-Markdown starts a
      // list item's or definition's content shows the rest of it is written
      // that way, so the rest is read from there on (ex. `      text` beneath
      // `    !!! note` within `- item` is a paragraph rather than code)
      if header_indent > 0 && self.starts_python_markdown_block_at(lines[index], header_indent) {
        let mut shifted = take_lines();
        shifted.extend(lines[index..].iter().map(|line| line.strip_columns(header_indent)));
        self.parse_blocks_into(&shifted, 0, nodes);
        give_lines(shifted);
        return Some(lines[index].rest_start());
      }
      let end = self.parse_block(lines, index, header_indent, nodes);
      // every block takes at least the line it starts on, and a block that took
      // none would leave this reading the same line forever
      debug_assert!(end > index, "no block was read at line {}", index);
      index = end.max(index + 1);
    }
    None
  }

  /// Parses the block starting at `index`, returning the line to continue at.
  ///
  /// `header_indent` is how far past the start of the lines Python-Markdown
  /// starts the content of the container they're in (see
  /// [`python_markdown_content_column`]).
  fn parse_block(
    &self,
    lines: &[ContentLine<'a>],
    index: usize,
    header_indent: usize,
    nodes: &mut Vec<Node<'a>>,
  ) -> usize {
    let line = lines[index];

    // a line the container above took as the lazy continuation of a paragraph
    // can only ever be more of that paragraph, and the text after a task list
    // marker can only be the paragraph the marker begins
    if line.is_lazy {
      return self.parse_paragraph(lines, index, nodes);
    }
    if line.indent_columns() >= CODE_INDENT {
      return self.parse_indented_code(lines, index, nodes);
    }

    let rest = line.rest();
    match rest.as_bytes().first() {
      Some(b'>') => self.parse_block_quote(lines, index, nodes),
      Some(b'#') if atx_heading_level(rest).is_some() => self.parse_atx_heading(lines, index, nodes),
      Some(b'`') | Some(b'~') if code_fence(rest).is_some() => self.parse_fenced_code(lines, index, nodes),
      Some(b'<') if html_block_kind(rest, false).is_some() => self.parse_html_block(lines, index, nodes),
      Some(b'[') if footnote_definition_name(rest).is_some() => self.parse_footnote_definition(lines, index, nodes),
      Some(b'!' | b'?' | b'=') if self.is_python_markdown_block_header(line) => {
        self.parse_python_markdown_block(lines, index, nodes)
      }
      Some(_) if is_thematic_break(rest) => {
        nodes.push(
          HorizontalRule {
            span: line.trim_end().span(),
          }
          .into(),
        );
        index + 1
      }
      Some(_) if list_marker(rest).is_some() => self.parse_list(lines, index, header_indent, nodes),
      _ => self.parse_paragraph(lines, index, nodes),
    }
  }

  // ==== leaf blocks ====

  fn parse_atx_heading(&self, lines: &[ContentLine<'a>], index: usize, nodes: &mut Vec<Node<'a>>) -> usize {
    let line = lines[index].trimmed();
    let level = atx_heading_level(line.text).unwrap();
    let content = line.strip_bytes(level as usize).strip_columns(usize::MAX).trim_end();
    // trailing hashes close the heading when whitespace separates them from
    // its text
    let closing = content.text.trim_end_matches('#');
    let content = if closing.len() != content.text.len() && (closing.is_empty() || closing.ends_with([' ', '\t'])) {
      let mut content = content;
      content.text = closing;
      content.trim_end()
    } else {
      content
    };

    nodes.push(
      Heading {
        span: Span::new(line.start, lines[index].trim_end().end()),
        level,
        style: HeadingStyle::Atx,
        children: self.parse_inlines(&[content]),
      }
      .into(),
    );
    index + 1
  }

  fn parse_fenced_code(&self, lines: &[ContentLine<'a>], index: usize, nodes: &mut Vec<Node<'a>>) -> usize {
    let open_line = lines[index];
    let indent = open_line.indent_columns();
    let fence = code_fence(open_line.rest()).unwrap();
    let info = open_line.rest()[fence.len..].trim_matches(SPACES);

    let mut end = index + 1;
    let mut content_end = index + 1;
    while end < lines.len() {
      if is_closing_fence(lines[end], &fence) {
        content_end = end;
        end += 1;
        break;
      }
      end += 1;
      content_end = end;
    }

    let stripped: BumpVec<'a, ContentLine<'a>>;
    let content: &[ContentLine<'a>] = if indent == 0 {
      // the fence sits at the margin, so its lines carry nothing to strip
      &lines[index + 1..content_end]
    } else {
      stripped = BumpVec::from_iter_in(
        lines[index + 1..content_end]
          .iter()
          .map(|line| line.strip_columns(indent)),
        self.context.bump,
      );
      &stripped
    };
    let code = join_lines(content, self.source, !content.is_empty(), self.context.bump);

    nodes.push(
      CodeBlock {
        span: Span::new(open_line.rest_start(), lines[end - 1].trim_end().end()),
        fence: Some(CodeFence {
          fence_char: fence.char,
          fence_len: fence.len,
          info: (!info.is_empty()).then_some(info),
        }),
        code,
      }
      .into(),
    );
    end
  }

  fn parse_indented_code(&self, lines: &[ContentLine<'a>], index: usize, nodes: &mut Vec<Node<'a>>) -> usize {
    let mut end = index;
    let mut content_end = index;
    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() {
        end += 1;
        continue;
      }
      if line.indent_columns() < CODE_INDENT {
        break;
      }
      end += 1;
      content_end = end;
    }

    let content = BumpVec::from_iter_in(
      lines[index..content_end]
        .iter()
        .map(|line| line.strip_columns(CODE_INDENT)),
      self.context.bump,
    );
    nodes.push(
      CodeBlock {
        span: Span::new(lines[index].rest_start(), lines[content_end - 1].trim_end().end()),
        fence: None,
        code: join_lines(&content, self.source, true, self.context.bump),
      }
      .into(),
    );
    content_end
  }

  fn parse_html_block(&self, lines: &[ContentLine<'a>], index: usize, nodes: &mut Vec<Node<'a>>) -> usize {
    let kind = html_block_kind(lines[index].rest(), false).unwrap();
    let mut end = index;
    while end < lines.len() {
      let line = lines[end];
      match &kind {
        HtmlBlockKind::Closes(markers) => {
          let contains_close = find_close_marker(line.text, markers).is_some();
          end += 1;
          if contains_close {
            break;
          }
        }
        HtmlBlockKind::BlankLine => {
          if line.is_blank() {
            break;
          }
          end += 1;
        }
      }
    }

    let content = BumpVec::from_iter_in(lines[index..end].iter().map(|line| line.trim_end()), self.context.bump);
    nodes.push(
      Html {
        span: Span::new(lines[index].start, content.last().unwrap().end()),
        text: join_lines(&content, self.source, false, self.context.bump),
        is_block: true,
      }
      .into(),
    );
    end
  }

  // ==== container blocks ====

  fn parse_block_quote(&self, lines: &[ContentLine<'a>], index: usize, nodes: &mut Vec<Node<'a>>) -> usize {
    let mut content = take_lines();
    let mut end = index;
    let mut paragraph = OpenParagraph::new(self.context.bump);

    while end < lines.len() {
      let line = lines[end];
      if line.indent_columns() < CODE_INDENT && line.starts_with(">") {
        // a single space after the marker is part of it
        let line = line.trimmed().strip_bytes(1).strip_columns(1);
        paragraph.push(line);
        content.push(line);
        end += 1;
        continue;
      }
      // a paragraph within the quote can continue on a line without a marker
      if self.continues_paragraph(&paragraph, lines, end) {
        let line = line.as_lazy();
        paragraph.push(line);
        content.push(line);
        end += 1;
        continue;
      }
      break;
    }

    let span = Span::new(lines[index].rest_start(), lines[end - 1].trim_end().end());
    let children = self.parse_blocks(&content).into_bump_slice();
    give_lines(content);
    nodes.push(BlockQuote { span, children }.into());
    end
  }

  fn parse_list(
    &self,
    lines: &[ContentLine<'a>],
    index: usize,
    header_indent: usize,
    nodes: &mut Vec<Node<'a>>,
  ) -> usize {
    let first = list_marker(lines[index].rest()).unwrap();
    let mut items = take_nodes();
    let mut end = index;

    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() {
        // whether a blank line ends the list is decided by the item that
        // follows it, since one may sit between two items of a loose list
        end += 1;
        continue;
      }
      if line.indent_columns() >= CODE_INDENT {
        break;
      }
      let rest = line.rest();
      if is_thematic_break(rest) {
        break;
      }
      let Some(marker) = list_marker(rest) else { break };
      if marker.char != first.char || marker.is_ordered != first.is_ordered {
        break;
      }
      let (item, next) = self.parse_item(lines, end, &marker, header_indent);
      items.push(item.into());
      end = next;
    }

    // any blank lines that followed the last item aren't part of the list
    let last_line = items.last().map(|item| item.span().end).unwrap_or(lines[index].end());
    let items = finish_nodes(items, self.context.bump);
    nodes.push(
      List {
        span: Span::new(lines[index].rest_start(), last_line),
        start_index: first.is_ordered.then_some(first.start_index),
        marker_char: first.char,
        children: items.into_bump_slice(),
      }
      .into(),
    );
    end
  }

  fn parse_item(
    &self,
    lines: &[ContentLine<'a>],
    index: usize,
    marker: &ListMarker,
    container_header_indent: usize,
  ) -> (Item<'a>, usize) {
    let start_line = lines[index].trimmed();
    let marker_span = Span::new(start_line.start, start_line.start + marker.len);
    let after_marker = start_line.strip_bytes(marker.len);

    // the item's content starts after the whitespace that follows its marker,
    // unless there's a lot of it or none of it
    let spaces = after_marker.indent_columns();
    let spaces = if after_marker.is_blank() || spaces > CODE_INDENT {
      1
    } else {
      spaces
    };
    // measured from where the container the item is in starts, which is what
    // its lines have already had stripped off them
    let content_indent = lines[index].indent_columns() + marker.len + spaces;

    let mut content = take_lines();
    content.push(after_marker.strip_columns(spaces));
    // an item may begin with at most one blank line, so a second one before
    // any content ends it
    let begins_blank = content[0].is_blank();
    let mut paragraph = OpenParagraph::new(self.context.bump);
    paragraph.push(content[0]);
    let mut end = index + 1;
    let mut last_content = end;
    let python_markdown_column = python_markdown_content_column(lines[index].indent_columns(), container_header_indent);
    // where the item's content is read from, which is before where CommonMark
    // starts it from a block of Python-Markdown's written where Python-Markdown
    // starts it on (see below)
    let mut strip_indent = content_indent;
    let mut wide_marker_start = None;
    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() {
        if begins_blank && last_content == index + 1 {
          break;
        }
        // a blank line carries the item's indentation as much as any other,
        // and what's left of it is content of whatever block it falls within
        let line = line.strip_columns(strip_indent);
        paragraph.push(line);
        content.push(line);
        end += 1;
        continue;
      }
      if line.indent_columns() >= strip_indent {
        let line = line.strip_columns(strip_indent);
        paragraph.push(line);
        content.push(line);
        end += 1;
        last_content = end;
        continue;
      }
      // a marker five or more columns wide (ex. `100.`) starts the item's
      // content past where Python-Markdown does, so a block of Python-Markdown's
      // written where it starts the content is within the item for it, along
      // with what follows (ex. `    !!! note` beneath `100. item`)
      if wide_marker_start.is_none()
        && python_markdown_column < content_indent
        && lines[end - 1].is_blank()
        && self.starts_python_markdown_block_at(line, python_markdown_column)
      {
        strip_indent = python_markdown_column;
        wide_marker_start = Some(line.rest_start());
        continue;
      }
      // another item of the list ends this one, no matter what number it
      // starts at, because the paragraph within it isn't what's being
      // continued at this point. An indented marker is code rather than an
      // item, and a lazy line never carried a marker at all, so neither of
      // those ends anything.
      if !line.is_lazy && line.indent_columns() < CODE_INDENT && list_marker(line.rest()).is_some() {
        break;
      }
      if self.continues_paragraph(&paragraph, lines, end) {
        let line = line.as_lazy();
        paragraph.push(line);
        content.push(line);
        end += 1;
        last_content = end;
        continue;
      }
      break;
    }
    content.truncate(content.len() - (end - last_content));
    let end = last_content;

    let (task_marker, content) = split_task_list_marker(content);
    let header_indent = python_markdown_column.saturating_sub(content_indent);
    let (mut children, python_markdown_start) = self.parse_container_blocks(&content, header_indent);
    let python_markdown_start = wide_marker_start.or(python_markdown_start);
    let uses_python_markdown_indent = uses_python_markdown_indent(&children, header_indent, python_markdown_start);
    give_lines(content);
    remove_indent_beside_marker(&mut children, self.source);
    let (children, sub_lists) = split_trailing_lists(children.into_bump_slice());

    let item = Item {
      span: Span::new(start_line.start, lines[end - 1].trim_end().end()),
      marker_span,
      marker: task_marker,
      children,
      sub_lists,
      python_markdown_start,
      uses_python_markdown_indent,
    };
    (item, end)
  }

  fn parse_footnote_definition(&self, lines: &[ContentLine<'a>], index: usize, nodes: &mut Vec<Node<'a>>) -> usize {
    let start_line = lines[index].trimmed();
    let name = footnote_definition_name(start_line.text).unwrap();
    let marker_len = name.len() + 4; // `[^` + name + `]:`

    let mut content = take_lines();
    content.push(start_line.strip_bytes(marker_len).strip_columns(usize::MAX));
    let mut paragraph = OpenParagraph::new(self.context.bump);
    paragraph.push(content[0]);
    let mut end = index + 1;
    let mut last_content = end;
    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() {
        let line = line.strip_columns(CODE_INDENT);
        paragraph.push(line);
        content.push(line);
        end += 1;
        continue;
      }
      if line.indent_columns() >= CODE_INDENT {
        let line = line.strip_columns(CODE_INDENT);
        paragraph.push(line);
        content.push(line);
        end += 1;
        last_content = end;
        continue;
      }
      if self.continues_paragraph(&paragraph, lines, end) {
        let line = line.as_lazy();
        paragraph.push(line);
        content.push(line);
        end += 1;
        last_content = end;
        continue;
      }
      break;
    }
    content.truncate(content.len() - (end - last_content));
    let end = last_content;

    let mut children = self.parse_blocks(&content);
    give_lines(content);
    remove_indent_beside_marker(&mut children, self.source);

    nodes.push(
      FootnoteDefinition {
        span: Span::new(start_line.start, lines[end - 1].trim_end().end()),
        name,
        children: children.into_bump_slice(),
      }
      .into(),
    );
    end
  }

  /// Parses a block of one of Python-Markdown's extensions (ex. an admonition),
  /// which holds the lines indented by four columns beneath its header line.
  ///
  /// Unlike a container of CommonMark's, the block has no lazy continuation:
  /// Python-Markdown ends it at the first line that isn't indented.
  fn parse_python_markdown_block(&self, lines: &[ContentLine<'a>], index: usize, nodes: &mut Vec<Node<'a>>) -> usize {
    let header = lines[index].trimmed().trim_end();

    let mut content = take_lines();
    let mut end = index + 1;
    let mut last_content = end;
    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() {
        content.push(line.strip_columns(CODE_INDENT));
        end += 1;
        continue;
      }
      if line.indent_columns() < CODE_INDENT {
        break;
      }
      // a container's lazy line can't be more than the paragraph it continues
      // in CommonMark, but Python-Markdown reads the lines it gathers for a
      // block quote as blocks of their own, so the block's content can be
      // written without the quote's markers (ex. `> !!! note` with the content
      // beneath it unquoted)
      content.push(ContentLine {
        is_lazy: false,
        ..line.strip_columns(CODE_INDENT)
      });
      end += 1;
      last_content = end;
    }
    content.truncate(content.len() - (end - last_content));
    let end = last_content;

    let children = self.parse_blocks(&content);
    give_lines(content);

    nodes.push(
      PythonMarkdownBlock {
        span: Span::new(header.start, lines[end - 1].trim_end().end()),
        header: header.text,
        children: children.into_bump_slice(),
      }
      .into(),
    );
    end
  }

  /// Whether the line is the header of a block of one of Python-Markdown's
  /// extensions, which is only read where the option to read them is on.
  ///
  /// Python-Markdown only reads a header written at the start of the line, so
  /// one that's indented at all is the text it looks like.
  fn is_python_markdown_block_header(&self, line: ContentLine<'a>) -> bool {
    self.python_markdown_blocks
      && line.virtual_spaces == 0
      && !line.text.starts_with([' ', '\t'])
      && is_python_markdown_block_header(line.text)
  }

  /// Whether a block of one of Python-Markdown's extensions starts on the
  /// line with its header indented by exactly `indent` columns, which is where
  /// Python-Markdown starts the content of the list item or definition the
  /// line is in.
  fn starts_python_markdown_block_at(&self, line: ContentLine<'a>, indent: usize) -> bool {
    self.python_markdown_blocks
      && !line.is_lazy
      && line.indent_columns() == indent
      && is_python_markdown_block_header(line.rest())
  }

  // ==== paragraphs and what they can turn into ====

  /// Gathers the lines of a paragraph, which may end up being a setext
  /// heading, a table or a definition list instead.
  fn parse_paragraph(&self, lines: &[ContentLine<'a>], index: usize, nodes: &mut Vec<Node<'a>>) -> usize {
    // the definitions a paragraph begins with are blocks of their own, and the
    // rest of it carries on as the paragraph they were taken from -- so what
    // follows them only starts a block of its own if it could have interrupted
    // that paragraph. Nothing is looked at this way until a definition has been
    // taken, since the line this was called with has to be read as a paragraph
    // whatever it looks like -- leaving it for another block to read would
    // leave it for this to be called with again
    let after_definitions = self.push_link_reference_definitions(lines, index, nodes);
    let index = if after_definitions == index {
      index
    } else {
      if after_definitions >= lines.len() || lines[after_definitions].is_blank() {
        return after_definitions;
      }
      if lines[after_definitions].indent_columns() < CODE_INDENT && self.interrupts_paragraph(lines, after_definitions)
      {
        return after_definitions;
      }
      after_definitions
    };

    // the lines of a paragraph are taken as they are, so the content is the
    // run of them that it reaches rather than a gathered up copy
    let content_start = index;
    let mut end = index + 1;

    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() {
        break;
      }
      let rest = line.rest();

      // a line without the prefix of the container it's in can only be more of
      // the paragraph, never the start of one of these
      if line.indent_columns() < CODE_INDENT && !line.is_lazy {
        if let Some(level) = setext_heading_level(rest) {
          let content = &lines[content_start..end];
          nodes.push(
            Heading {
              span: Span::new(content[0].rest_start(), line.trim_end().end()),
              level,
              style: HeadingStyle::Setext,
              children: self.parse_inlines(content),
            }
            .into(),
          );
          return end + 1;
        }
        // a delimiter row turns the line above it into a table's header,
        // leaving the rest of the paragraph above the table
        if let Some(alignment) = table_delimiter_row(rest, lines[end - 1].rest(), self.context.bump) {
          self.push_paragraph(&lines[content_start..end - 1], nodes);
          return self.parse_table(lines, end, alignment, nodes);
        }
        if is_definition_marker(rest) {
          return self.parse_definition_list(lines, end, &lines[content_start..end], nodes);
        }
      }
      if !line.is_lazy && line.indent_columns() < CODE_INDENT && self.interrupts_paragraph(lines, end) {
        break;
      }

      end += 1;
    }
    let content = &lines[content_start..end];

    // a blank line may separate the terms of a definition list from their
    // definitions
    let after_blanks = skip_blank_lines(lines, end);
    if after_blanks < lines.len()
      && lines[after_blanks].indent_columns() < CODE_INDENT
      && is_definition_marker(lines[after_blanks].rest())
    {
      return self.parse_definition_list(lines, after_blanks, content, nodes);
    }

    self.push_paragraph(content, nodes);
    end
  }

  fn push_paragraph(&self, content: &[ContentLine<'a>], nodes: &mut Vec<Node<'a>>) {
    if content.is_empty() {
      return;
    }
    nodes.push(
      Paragraph {
        span: Span::new(content[0].rest_start(), content.last().unwrap().trim_end().end()),
        children: self.parse_inlines(content),
        marker: None,
      }
      .into(),
    );
  }

  /// Pushes the link reference definitions that begin at `index`, returning
  /// the line that follows them.
  ///
  /// They can only appear where a paragraph would begin, so this looks no
  /// further than what ends one: a blank line, a block that interrupts it, or
  /// an underline that makes a heading of it.
  fn push_link_reference_definitions(
    &self,
    lines: &[ContentLine<'a>],
    index: usize,
    nodes: &mut Vec<Node<'a>>,
  ) -> usize {
    // a definition opens with its label, so a block that starts with anything
    // else holds none and doesn't have to be gathered up to be looked through
    if !lines[index].starts_with("[") {
      return index;
    }

    let mut block_end = index + 1;
    while block_end < lines.len() && !lines[block_end].is_blank() {
      let line = lines[block_end];
      // a definition has to be complete before an underline, which makes a
      // heading of whatever the definitions above it leave -- so an underline
      // is never the destination a definition was still waiting for
      if !line.is_lazy
        && line.indent_columns() < CODE_INDENT
        && (self.interrupts_paragraph(lines, block_end) || setext_heading_level(line.rest()).is_some())
      {
        break;
      }
      block_end += 1;
    }
    let content = &lines[index..block_end];
    if !content.iter().any(|line| contains_bracket_colon(line.text)) {
      return index;
    }

    let text = InlineText::new(content, self.source, self.context.bump);
    let mut pos = 0;
    let mut found = 0;
    while let Some((end, definition)) = links::match_link_reference_definition(&text, pos) {
      nodes.push(definition.into());
      found += text.str_between(pos, end).matches('\n').count() + 1;
      pos = end + 1; // move past the line's newline
      if pos >= text.len() {
        break;
      }
    }
    index + found.min(content.len())
  }

  /// Parses the table whose delimiter row is at `delimiter_index`, its header
  /// being the line directly above that row.
  fn parse_table(
    &self,
    lines: &[ContentLine<'a>],
    delimiter_index: usize,
    column_alignment: &'a [ColumnAlignment],
    nodes: &mut Vec<Node<'a>>,
  ) -> usize {
    let header_line = lines[delimiter_index - 1];
    let header = TableHead {
      span: header_line.trim_end().span(),
      cells: self
        .context
        .bump
        .alloc_slice_fill_iter(self.parse_table_cells(header_line)),
    };

    let mut rows = Vec::new();
    let mut end = delimiter_index + 1;
    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() || line.is_lazy || line.indent_columns() >= CODE_INDENT {
        break;
      }
      if self.interrupts_paragraph(lines, end) {
        break;
      }
      // a row holds every cell it was written with, even the ones past the
      // last column -- those aren't rendered, but they are still text of the
      // file, and a row short of cells is filled out to the last column
      let mut cells = self.parse_table_cells(line);
      let row_end = line.trim_end().end();
      while cells.len() < column_alignment.len() {
        cells.push(TableCell {
          span: Span::new(row_end, row_end),
          children: &[],
        });
      }
      rows.push(TableRow {
        span: line.trim_end().span(),
        cells: self.context.bump.alloc_slice_fill_iter(cells),
      });
      end += 1;
    }

    nodes.push(
      Table {
        span: Span::new(header_line.rest_start(), lines[end - 1].trim_end().end()),
        header,
        column_alignment,
        rows: self.context.bump.alloc_slice_fill_iter(rows),
      }
      .into(),
    );
    end
  }

  fn parse_table_cells(&self, line: ContentLine<'a>) -> Vec<TableCell<'a>> {
    let mut cells = Vec::new();
    for (start, end) in table_cell_ranges(line.rest(), self.context.bump) {
      let mut cell = line.trimmed();
      cell = cell.strip_bytes(start);
      cell.text = &cell.text[..end - start];
      let cell = cell.strip_columns(usize::MAX).trim_end();
      cells.push(TableCell {
        span: cell.span(),
        children: self.parse_inlines(&[cell]),
      });
    }
    cells
  }

  /// Parses the definition list whose first group of terms is `titles` and
  /// whose first definition marker is at `marker_index`.
  fn parse_definition_list(
    &self,
    lines: &[ContentLine<'a>],
    marker_index: usize,
    titles: &[ContentLine<'a>],
    nodes: &mut Vec<Node<'a>>,
  ) -> usize {
    // the list begins where its first term does, which has to be read before
    // the loop below replaces `titles` with the next group of them
    let list_start = titles.first().unwrap_or(&lines[marker_index]).rest_start();
    let mut children = take_nodes();
    let mut end = marker_index;
    let mut titles = titles;

    loop {
      for title in titles {
        let title = title.trimmed().trim_end();
        children.push(
          DefinitionListTitle {
            span: title.span(),
            children: self.parse_inlines(&[title]),
          }
          .into(),
        );
      }

      // the definitions that follow the terms
      while end < lines.len() {
        let next = skip_blank_lines(lines, end);
        if next >= lines.len() || !is_definition_marker(lines[next].rest()) {
          break;
        }
        end = self.parse_definition(lines, next, &mut children);
      }

      // another group of terms continues the same list
      let next = skip_blank_lines(lines, end);
      let Some(group_end) = self.definition_group_end(lines, next) else {
        break;
      };
      titles = &lines[next..group_end];
      end = group_end;
    }

    let span = Span::new(list_start, children.last().unwrap().span().end);
    let children = finish_nodes(children, self.context.bump).into_bump_slice();
    nodes.push(DefinitionList { span, children }.into());
    end
  }

  fn parse_definition(&self, lines: &[ContentLine<'a>], index: usize, children: &mut Vec<Node<'a>>) -> usize {
    let start_line = lines[index].trimmed();
    let after_marker = start_line.strip_bytes(1);
    let spaces = after_marker.indent_columns();
    let spaces = if after_marker.is_blank() || spaces > CODE_INDENT {
      1
    } else {
      spaces
    };
    let content_indent = lines[index].indent_columns() + 1 + spaces;

    let mut content = take_lines();
    content.push(after_marker.strip_columns(spaces));
    let mut paragraph = OpenParagraph::new(self.context.bump);
    paragraph.push(content[0]);
    let mut end = index + 1;
    let mut last_content = end;
    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() {
        let line = line.strip_columns(content_indent);
        paragraph.push(line);
        content.push(line);
        end += 1;
        continue;
      }
      if !line.is_lazy && is_definition_marker(line.rest()) {
        break;
      }
      if line.indent_columns() >= content_indent {
        let line = line.strip_columns(content_indent);
        paragraph.push(line);
        content.push(line);
        end += 1;
        last_content = end;
        continue;
      }
      if self.continues_paragraph(&paragraph, lines, end) {
        let line = line.as_lazy();
        paragraph.push(line);
        content.push(line);
        end += 1;
        last_content = end;
        continue;
      }
      break;
    }
    content.truncate(content.len() - (end - last_content));
    let end = last_content;

    // Python-Markdown starts a definition's content four columns past its
    // marker too, the same as a list item's
    let header_indent = python_markdown_content_column(lines[index].indent_columns(), 0).saturating_sub(content_indent);
    let (mut definition_children, python_markdown_start) = self.parse_container_blocks(&content, header_indent);
    let uses_python_markdown_indent =
      uses_python_markdown_indent(&definition_children, header_indent, python_markdown_start);
    give_lines(content);
    remove_indent_beside_marker(&mut definition_children, self.source);
    children.push(
      DefinitionListDefinition {
        span: Span::new(start_line.start, lines[end - 1].trim_end().end()),
        children: definition_children.into_bump_slice(),
        python_markdown_start,
        uses_python_markdown_indent,
      }
      .into(),
    );
    end
  }

  /// The line the group of terms starting at `index` ends at, when the lines
  /// there are terms of a definition list.
  fn definition_group_end(&self, lines: &[ContentLine<'a>], index: usize) -> Option<usize> {
    let mut end = index;
    while end < lines.len() {
      let line = lines[end];
      if line.is_blank() || line.indent_columns() >= CODE_INDENT {
        return None;
      }
      if is_definition_marker(line.rest()) {
        return (end > index).then_some(end);
      }
      if !line.is_lazy && self.interrupts_paragraph(lines, end) {
        return None;
      }
      end += 1;
    }
    None
  }

  // ==== helpers ====

  fn parse_inlines(&self, content: &[ContentLine<'a>]) -> &'a [Node<'a>] {
    parse_inlines(content, self.context)
  }

  /// Whether the line starts a block that can appear in the middle of a
  /// paragraph, ending it.
  fn interrupts_paragraph(&self, lines: &[ContentLine<'a>], index: usize) -> bool {
    let line = lines[index];
    if line.indent_columns() >= CODE_INDENT {
      return false; // indented code can't interrupt a paragraph
    }
    let rest = line.rest();
    match rest.as_bytes().first() {
      None => true,
      Some(b'>') => true,
      Some(b'#') => atx_heading_level(rest).is_some(),
      Some(b'`') | Some(b'~') => code_fence(rest).is_some(),
      Some(b'<') => html_block_kind(rest, true).is_some(),
      Some(b'[') => footnote_definition_name(rest).is_some(),
      // Python-Markdown reads the header of one of its blocks wherever a line
      // begins, splitting the paragraph it's written in
      Some(b'!' | b'?' | b'=') if self.is_python_markdown_block_header(line) => true,
      Some(_) if is_thematic_break(rest) => true,
      // a list item only interrupts a paragraph when it isn't empty, and an
      // ordered one has to start at 1
      Some(_) => match list_marker(rest) {
        Some(marker) => {
          !rest[marker.len..].trim_matches(SPACES).is_empty() && (!marker.is_ordered || marker.start_index == 1)
        }
        None => false,
      },
    }
  }

  /// Whether the line continues the paragraph the container's content ends
  /// with, which is the only thing a line missing the container's prefix can
  /// do.
  fn continues_paragraph(&self, paragraph: &OpenParagraph<'a>, lines: &[ContentLine<'a>], index: usize) -> bool {
    paragraph.is_open() && !lines[index].is_blank() && !self.starts_block_beside_container(lines, index)
  }

  /// Whether the line starts a block where the prefix of the container above it
  /// is missing.
  ///
  /// The block starts beside that container rather than within its paragraph,
  /// so the rules that only hold for interrupting a paragraph (an empty list
  /// item, an ordered list that doesn't begin at 1) don't apply here.
  fn starts_block_beside_container(&self, lines: &[ContentLine<'a>], index: usize) -> bool {
    let line = lines[index];
    if line.indent_columns() >= CODE_INDENT {
      return false; // indented code continues a paragraph rather than starting
    }
    let rest = line.rest();
    match rest.as_bytes().first() {
      Some(_) if list_marker(rest).is_some() => true,
      _ => self.interrupts_paragraph(lines, index),
    }
  }
}

/// Whether the text would begin a block if it were at the start of a line
/// within a paragraph, which is what stops the formatter from moving it there.
pub fn starts_block_in_paragraph(text: &str) -> bool {
  let text = text.trim_start_matches([' ', '\t']);
  match text.as_bytes().first() {
    None => false,
    Some(b'>') => true,
    Some(b'#') => atx_heading_level(text).is_some(),
    Some(b'`') | Some(b'~') => code_fence(text).is_some(),
    Some(b'<') => html_block_kind(text, true).is_some(),
    Some(b'[') => footnote_definition_name(text).is_some(),
    // an underline turns the line above it into a heading rather than
    // interrupting it, but either way the text can't be moved to a line start
    Some(b'=') | Some(b'-') if setext_heading_level(text).is_some() => true,
    Some(_) if is_thematic_break(text) => true,
    // a row of dashes and pipes turns the line above it into a table's header
    Some(_) if is_table_delimiter_shape(text) => true,
    // a definition marker turns the line above it into a term
    Some(b':') if is_definition_marker(text) => true,
    Some(_) => match list_marker(text) {
      Some(marker) => {
        !text[marker.len..].trim_matches(SPACES).is_empty() && (!marker.is_ordered || marker.start_index == 1)
      }
      None => false,
    },
  }
}

/// Whether the text would begin a block of its own where a block begins,
/// rather than being read as the paragraph it's written as.
///
/// This is stricter than what can interrupt a paragraph, which is what
/// [`starts_block_in_paragraph`] answers: a complete html tag opens a block
/// where one begins, a list marker opens a list whatever it counts from and
/// with nothing written after it, and a link reference definition is read as
/// one rather than as text.
pub fn starts_block_at_block_start(text: &str) -> bool {
  if starts_block_in_paragraph(text) {
    return true;
  }
  let text = text.trim_start_matches([' ', '\t']);
  match text.as_bytes().first() {
    None => false,
    Some(b'<') => html_block_kind(text, false).is_some(),
    Some(b'[') => opens_link_reference_definition(text),
    Some(_) => list_marker(text).is_some(),
  }
}

/// Whether the text opens with a link label followed by the colon that makes
/// it a definition, which is as much of one as has to be read to know that the
/// line isn't the paragraph it would otherwise be.
fn opens_link_reference_definition(text: &str) -> bool {
  let mut is_escaped = false;
  for (index, character) in text.char_indices().skip(1) {
    if is_escaped {
      is_escaped = false;
      continue;
    }
    match character {
      '\\' => is_escaped = true,
      ']' => return text[index + 1..].starts_with(':'),
      '\n' => return false,
      _ => {}
    }
  }
  false
}

/// Where a backslash has to be written for the text not to start a block of its
/// own, when the text is written where a block starts.
///
/// More starts a block there than can interrupt a paragraph: an item with
/// nothing in it and an ordered list that doesn't begin at 1 are read as the
/// text they are in the middle of a paragraph, and as a list at the start of
/// one.
pub fn block_start_escape(text: &str) -> Option<usize> {
  escape_position(text, list_marker(text).is_some())
}

/// Where a backslash has to be written for the text not to be read together
/// with the line above it, when the text is written at the start of a line
/// within a paragraph.
///
/// More is read that way than starts a block: a row of dashes underlines the
/// line above into a heading, and a row of dashes and pipes makes a table of
/// it.
pub fn line_start_escape(text: &str) -> Option<usize> {
  escape_position(text, list_marker(text).is_some() || starts_block_in_paragraph(text))
}

fn escape_position(text: &str, is_markup: bool) -> Option<usize> {
  if !is_markup {
    return None;
  }
  // an ordered marker is escaped at the character that ends it, since a digit
  // isn't something a backslash can be written before. Everything else is
  // written with the character that makes it markup first
  Some(match list_marker(text) {
    Some(marker) if marker.is_ordered => marker.len - 1,
    _ => 0,
  })
}

/// Whether the text is made of the characters a table's delimiter row is, which
/// is what it takes for the line above it to become a header.
fn is_table_delimiter_shape(text: &str) -> bool {
  // the first byte rules most text out before the scans that look through all
  // of it, which the formatter asks about a line at a time as it wraps one
  matches!(text.as_bytes().first(), Some(b'-' | b':' | b'|' | b' ' | b'\t'))
    && memchr::memchr(b'-', text.as_bytes()).is_some()
    && has_unescaped_pipe(text)
    && text.bytes().all(|b| matches!(b, b'-' | b':' | b'|' | b' ' | b'\t'))
}

// ==== block recognition ====

fn atx_heading_level(text: &str) -> Option<u8> {
  let level = text.bytes().take_while(|b| *b == b'#').count();
  let is_heading = (1..=6).contains(&level) && matches!(text.as_bytes().get(level), None | Some(b' ') | Some(b'\t'));
  is_heading.then_some(level as u8)
}

fn setext_heading_level(text: &str) -> Option<u8> {
  let text = text.trim_end_matches(SPACES);
  let first = text.as_bytes().first()?;
  if !matches!(first, b'=' | b'-') || !text.bytes().all(|b| b == *first) {
    return None;
  }
  Some(if *first == b'=' { 1 } else { 2 })
}

fn is_thematic_break(text: &str) -> bool {
  let Some(first) = text.as_bytes().first() else {
    return false;
  };
  if !matches!(first, b'-' | b'_' | b'*') {
    return false;
  }
  let mut count = 0;
  for byte in text.bytes() {
    match byte {
      b' ' | b'\t' => continue,
      byte if byte == *first => count += 1,
      _ => return false,
    }
  }
  count >= 3
}

/// Tracks whether the content gathered for a container ends in the middle of a
/// paragraph, which is the only thing a line that's missing the container's
/// prefix can continue.
struct OpenParagraph<'a> {
  /// The arena the paragraphs of the containers within are tracked in.
  bump: &'a Bump,
  fence: Option<CodeFenceInfo>,
  /// The html block the content ends within, which runs until what closes
  /// that kind of block and holds no paragraph.
  html: Option<HtmlBlockKind>,
  is_open: bool,
  /// The single line the open paragraph holds so far, which a delimiter row
  /// would turn into a table's header.
  header: Option<ContentLine<'a>>,
  /// The container the content ends within, whose own paragraph is the one a
  /// lazy line would reach.
  inner: Option<(Container, &'a mut OpenParagraph<'a>)>,
  /// How many containers this is tracked within, which is held to the same
  /// limit the parser is.
  depth: usize,
}

impl<'a> OpenParagraph<'a> {
  fn new(bump: &'a Bump) -> OpenParagraph<'a> {
    OpenParagraph {
      bump,
      fence: None,
      html: None,
      is_open: false,
      header: None,
      inner: None,
      depth: 0,
    }
  }

  fn push(&mut self, line: ContentLine<'a>) {
    // a code block runs until its fence closes, whatever is in between
    if let Some(fence) = &self.fence {
      if is_closing_fence(line, fence) {
        self.fence = None;
      }
      return;
    }
    // an html block runs until its close marker, or until a blank line, and
    // holds no paragraph either way
    match &self.html {
      Some(HtmlBlockKind::Closes(markers)) => {
        if find_close_marker(line.text, markers).is_some() {
          self.html = None;
        }
        return;
      }
      Some(HtmlBlockKind::BlankLine) => {
        if !line.is_blank() {
          return;
        }
        self.html = None;
      }
      None => {}
    }
    if line.is_blank() {
      self.is_open = false;
      self.inner = None;
      return;
    }
    // a line taken as a lazy continuation is more of the paragraph that was
    // already open, whatever else it may look like
    if line.is_lazy {
      if let Some((_, inner)) = &mut self.inner {
        inner.push(line);
      }
      return;
    }
    // a line that keeps the prefix of the container the content is within
    // belongs to that container, so it decides what's open
    if let Some((container, inner)) = &mut self.inner {
      if let Some(content) = container.strip(line) {
        inner.push(content);
        self.is_open = inner.is_open();
        return;
      }
    }

    if self.is_open {
      // a paragraph that turns out to be a table's header stops being one
      if let Some(header) = self.header.take() {
        if line.indent_columns() < CODE_INDENT && table_delimiter_row(line.rest(), header.rest(), self.bump).is_some() {
          self.is_open = false;
          return;
        }
      }
      // an indented line, or one that starts no block of its own, is more of
      // the paragraph
      if line.indent_columns() >= CODE_INDENT || !starts_block_in_paragraph(line.rest()) {
        return;
      }
      self.is_open = false;
      // an underline turns the paragraph above it into a heading, which holds
      // no paragraph for anything to continue
      if setext_heading_level(line.rest()).is_some() {
        self.inner = None;
        return;
      }
    }

    self.inner = None;
    let rest = line.rest();
    if line.indent_columns() >= CODE_INDENT {
      return; // indented code
    }
    if let Some(fence) = code_fence(rest) {
      self.fence = Some(fence);
      return;
    }
    // the blocks that hold no paragraph of their own end on their own line
    if atx_heading_level(rest).is_some() || is_thematic_break(rest) {
      return;
    }
    if let Some(kind) = html_block_kind(rest, false) {
      // a block closed by a marker may be closed on the line that opens it
      let closed = matches!(&kind, HtmlBlockKind::Closes(markers) if find_close_marker(rest, markers).is_some());
      if !closed {
        self.html = Some(kind);
      }
      return;
    }
    // what's open within a container is what a lazy line would continue,
    // because laziness reaches through however many containers are in between
    if let Some((container, content)) = Container::open(line) {
      // a line written as nothing but markers would nest this as deeply as it
      // has markers, and each of them is a frame of the stack
      if self.depth + 1 >= MAX_NESTING {
        return;
      }
      let mut inner = OpenParagraph {
        depth: self.depth + 1,
        ..OpenParagraph::new(self.bump)
      };
      inner.push(content);
      self.is_open = inner.is_open();
      self.inner = Some((container, self.bump.alloc(inner)));
      return;
    }
    self.is_open = true;
    self.header = Some(line);
  }

  fn is_open(&self) -> bool {
    self.is_open
  }
}

// the paragraphs of the containers within are tracked in the arena, which never
// runs destructors
const _: () = assert!(!std::mem::needs_drop::<OpenParagraph<'static>>());

/// A container a tracked line opened, which says how to reach the content of
/// the lines that follow it.
enum Container {
  BlockQuote,
  /// A list item, whose content is indented this far.
  Item(usize),
}

impl Container {
  /// The container a line opens, along with the content it holds on that line.
  fn open<'a>(line: ContentLine<'a>) -> Option<(Container, ContentLine<'a>)> {
    let rest = line.rest();
    if rest.starts_with('>') {
      // a single space after the marker is part of it
      return Some((Container::BlockQuote, line.trimmed().strip_bytes(1).strip_columns(1)));
    }
    let marker = list_marker(rest)?;
    let after_marker = line.trimmed().strip_bytes(marker.len);
    let spaces = after_marker.indent_columns();
    let spaces = if after_marker.is_blank() || spaces > CODE_INDENT {
      1
    } else {
      spaces
    };
    let indent = line.indent_columns() + marker.len + spaces;
    Some((Container::Item(indent), after_marker.strip_columns(spaces)))
  }

  /// The content of a line that carries this container's prefix.
  fn strip<'a>(&self, line: ContentLine<'a>) -> Option<ContentLine<'a>> {
    match self {
      Container::BlockQuote => (line.indent_columns() < CODE_INDENT && line.starts_with(">"))
        .then(|| line.trimmed().strip_bytes(1).strip_columns(1)),
      Container::Item(indent) => (line.indent_columns() >= *indent).then(|| line.strip_columns(*indent)),
    }
  }
}

struct CodeFenceInfo {
  char: char,
  len: usize,
}

fn code_fence(text: &str) -> Option<CodeFenceInfo> {
  let first = *text.as_bytes().first()?;
  if !matches!(first, b'`' | b'~') {
    return None;
  }
  let len = text.bytes().take_while(|b| *b == first).count();
  if len < 3 {
    return None;
  }
  // an info string can't contain a backtick when the fence is backticks
  if first == b'`' && text[len..].contains('`') {
    return None;
  }
  Some(CodeFenceInfo {
    char: first as char,
    len,
  })
}

fn is_closing_fence(line: ContentLine<'_>, fence: &CodeFenceInfo) -> bool {
  if line.indent_columns() >= CODE_INDENT {
    return false;
  }
  let rest = line.rest();
  let len = rest.bytes().take_while(|b| *b as char == fence.char).count();
  len >= fence.len && rest[len..].trim_matches(SPACES).is_empty()
}

struct ListMarker {
  /// The marker character (ex. `-` for a bullet or `.` for `1.`).
  char: char,
  /// How many bytes the marker takes up.
  len: usize,
  is_ordered: bool,
  start_index: u64,
}

fn list_marker(text: &str) -> Option<ListMarker> {
  let bytes = text.as_bytes();
  let first = *bytes.first()?;

  if matches!(first, b'-' | b'+' | b'*') {
    return followed_by_space(bytes, 1).then_some(ListMarker {
      char: first as char,
      len: 1,
      is_ordered: false,
      start_index: 0,
    });
  }

  if !first.is_ascii_digit() {
    return None;
  }
  let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
  if digits > 9 {
    return None;
  }
  let delimiter = *bytes.get(digits)?;
  if !matches!(delimiter, b'.' | b')') || !followed_by_space(bytes, digits + 1) {
    return None;
  }
  Some(ListMarker {
    char: delimiter as char,
    len: digits + 1,
    is_ordered: true,
    start_index: text[..digits].parse().ok()?,
  })
}

fn followed_by_space(bytes: &[u8], index: usize) -> bool {
  matches!(bytes.get(index), None | Some(b' ') | Some(b'\t'))
}

/// Whether the text could begin the header of a block of one of
/// Python-Markdown's extensions (ex. `!!! note`) if a line began with it.
///
/// This doesn't read the rest of the header, since the line the text begins
/// can end before anything that would keep it from being one, so it's for
/// keeping text off the start of a line rather than for reading a header.
pub fn starts_python_markdown_block(text: &str) -> bool {
  ["!!!", "???", "==="].iter().any(|marker| text.starts_with(marker))
}

/// Whether the line is the header of a block of one of Python-Markdown's
/// extensions, read as they read it:
///
/// - an admonition (ex. `!!! note "Title"`), which has to name at least one
///   type and may give a title in quotes
/// - a collapsible block from pymdownx's details (ex. `??? note` or `???+`),
///   which names types, gives a title, or both
/// - a content tab from pymdownx's tabbed (ex. `=== "Tab"`), whose marker can
///   be followed by `!` and `+` and which has to give a title
pub fn is_python_markdown_block_header(text: &str) -> bool {
  // Python-Markdown expands tabs to spaces before it reads a line, so a tab
  // separates the parts of a header as well as the spaces it becomes do
  if text.contains('\t') {
    return is_python_markdown_block_header(&expand_tabs(text));
  }
  let text = text.trim_end_matches(' ');
  if let Some(rest) = text.strip_prefix("!!!") {
    return matches!(types_and_title(rest), Some((true, _)));
  }
  if let Some(rest) = text.strip_prefix("???") {
    let rest = rest.strip_prefix('+').unwrap_or(rest);
    return matches!(types_and_title(rest), Some((has_type, has_title)) if has_type || has_title);
  }
  if let Some(rest) = text.strip_prefix("===") {
    let rest = ["!+", "+!", "!", "+"]
      .iter()
      .find_map(|flags| rest.strip_prefix(flags))
      .unwrap_or(rest);
    let title = rest.trim_start_matches(' ');
    return title.len() < rest.len() && is_quoted_title(title);
  }
  false
}

/// Reads what follows the marker of an admonition or collapsible block's
/// header, which is an optional space, then any number of types separated by
/// spaces, then an optional title in quotes after at least one space. Returns
/// whether it had any types and whether it had a title.
fn types_and_title(text: &str) -> Option<(bool, bool)> {
  let is_type_char = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
  let after_marker = text.strip_prefix(' ').unwrap_or(text);
  let mut rest = after_marker;
  let mut has_type = false;
  loop {
    let word_end = rest.find(|c| !is_type_char(c)).unwrap_or(rest.len());
    if word_end == 0 {
      break;
    }
    has_type = true;
    rest = &rest[word_end..];
    // another type is only read after spaces
    let after_spaces = rest.trim_start_matches(' ');
    if after_spaces.len() == rest.len() || !after_spaces.starts_with(is_type_char) {
      break;
    }
    rest = after_spaces;
  }
  if rest.is_empty() {
    return Some((has_type, false));
  }
  // the title is separated from what comes before it by at least one space,
  // which can be the one after the marker where there are no types
  let title = rest.trim_start_matches(' ');
  let has_space = title.len() < rest.len() || (!has_type && after_marker.len() < text.len());
  (has_space && is_quoted_title(title)).then_some((has_type, true))
}

fn is_quoted_title(text: &str) -> bool {
  text.len() >= 2 && text.starts_with('"') && text.ends_with('"')
}

/// The text with each tab replaced by the spaces that reach the next tab stop.
fn expand_tabs(text: &str) -> String {
  let mut expanded = String::with_capacity(text.len() + CODE_INDENT);
  let mut column = 0;
  for character in text.chars() {
    if character == '\t' {
      let width = CODE_INDENT - column % CODE_INDENT;
      expanded.extend(std::iter::repeat_n(' ', width));
      column += width;
    } else {
      expanded.push(character);
      column += 1;
    }
  }
  expanded
}

/// Whether the text is a `:` marker followed by whitespace or nothing, which
/// starts the definition of the term above it.
fn is_definition_marker(text: &str) -> bool {
  text.starts_with(':') && matches!(text.as_bytes().get(1), None | Some(b' ') | Some(b'\t'))
}

fn footnote_definition_name(text: &str) -> Option<&str> {
  let rest = text.strip_prefix("[^")?;
  let end = rest.find(']')?;
  let name = &rest[..end];
  if name.is_empty() || !rest[end + 1..].starts_with(':') {
    return None;
  }
  Some(name)
}

/// What ends an html block.
#[derive(PartialEq, Eq)]
enum HtmlBlockKind {
  /// The line containing any of the given markers.
  Closes(&'static [&'static str]),
  /// The next blank line.
  BlankLine,
}

/// What closes a block opened by a raw text element: the close tag of any of
/// them, not only the one that opened it.
const RAW_TEXT_CLOSE_TAGS: &[&str] = &["</pre>", "</script>", "</style>", "</textarea>"];

/// Whether the text is one html block of the same kind the line starts, all
/// the way to its end.
///
/// An html block can only be written back out differently where this holds of
/// what it is written as. A line that stops starting an html block, or starts
/// one of another kind, leaves what follows to be read as markdown -- and so
/// does moving text past what closes the block, because a block that is closed
/// by a marker rather than by a blank line ends on the line that marker is
/// written on, however much was written after it.
pub fn is_whole_html_block(original: &str, text: &str) -> bool {
  let kind = html_block_kind(first_line(text), false);
  if kind != html_block_kind(first_line(original), false) {
    return false;
  }
  match kind {
    Some(HtmlBlockKind::Closes(markers)) => match find_close_marker(text, markers) {
      // The block ends on the line its marker is written on, so that has to be
      // the last one: whatever was written after it would be read as markdown.
      // A marker holds no line break of its own, so it is on the last line
      // exactly when no break is written after it.
      Some(index) => !text[index..].contains('\n'),
      // nothing closes it, so it runs to the end of the text as it is
      None => true,
    },
    // the block ends at the first blank line, and the printer is held to
    // writing no blank line that wasn't already written
    Some(HtmlBlockKind::BlankLine) => true,
    None => false,
  }
}

/// The html block the text starts, if any. Blocks that consist of a single
/// complete tag can't interrupt a paragraph.
fn html_block_kind(text: &str, interrupting: bool) -> Option<HtmlBlockKind> {
  let rest = text.strip_prefix('<')?;

  if ["script", "pre", "style", "textarea"]
    .iter()
    .any(|name| starts_with_tag_name(rest, name))
  {
    return Some(HtmlBlockKind::Closes(RAW_TEXT_CLOSE_TAGS));
  }
  if rest.starts_with("!--") {
    return Some(HtmlBlockKind::Closes(&["-->"]));
  }
  if rest.starts_with('?') {
    return Some(HtmlBlockKind::Closes(&["?>"]));
  }
  if rest.starts_with("![CDATA[") {
    return Some(HtmlBlockKind::Closes(&["]]>"]));
  }
  // a declaration is `<!` followed by an ascii letter
  if rest.starts_with('!') && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
    return Some(HtmlBlockKind::Closes(&[">"]));
  }

  let name_start = rest.strip_prefix('/').unwrap_or(rest);
  let name_len = name_start.bytes().take_while(u8::is_ascii_alphanumeric).count();
  if HTML_BLOCK_TAGS
    .binary_search_by(|tag| compare_tag_name(tag, &name_start[..name_len]))
    .is_ok()
    && followed_by_tag_end(&name_start[name_len..])
  {
    return Some(HtmlBlockKind::BlankLine);
  }

  // a line that is nothing but one complete tag
  if interrupting {
    return None;
  }
  let line = InlineText::from_line(text);
  let end = links::match_html_tag(&line, 0)?;
  line
    .str_between(end, line.len())
    .trim_matches(SPACES)
    .is_empty()
    .then_some(HtmlBlockKind::BlankLine)
}

/// Where the first of the markers that close an html block is written in the
/// text.
fn find_close_marker(text: &str, markers: &[&str]) -> Option<usize> {
  markers
    .iter()
    .filter_map(|marker| find_ignore_ascii_case(text, marker))
    .min()
}

/// Where the marker is first written in the text, matched without regard to
/// case as a close tag can be written in any.
fn find_ignore_ascii_case(text: &str, marker: &str) -> Option<usize> {
  // compared as bytes because the marker is ascii, so a match can only start
  // on a character boundary
  let marker = marker.as_bytes();
  text
    .as_bytes()
    .windows(marker.len())
    .position(|window| window.eq_ignore_ascii_case(marker))
}

/// Whether the text starts with the tag name, which is matched without regard
/// to case and has to end where a tag's name can.
fn starts_with_tag_name(text: &str, name: &str) -> bool {
  // compared as bytes because the name's length may land within a character
  let bytes = text.as_bytes();
  bytes.len() >= name.len()
    && bytes[..name.len()].eq_ignore_ascii_case(name.as_bytes())
    && followed_by_tag_end(&text[name.len()..])
}

/// The text up to its first line break, which for an html block is the line
/// that decides whether it is one and where it ends.
fn first_line(text: &str) -> &str {
  match text.find('\n') {
    Some(index) => &text[..index],
    None => text,
  }
}

fn compare_tag_name(tag: &str, name: &str) -> std::cmp::Ordering {
  tag
    .bytes()
    .map(|b| b.to_ascii_lowercase())
    .cmp(name.bytes().map(|b| b.to_ascii_lowercase()))
}

fn followed_by_tag_end(text: &str) -> bool {
  matches!(text.as_bytes().first(), None | Some(b' ') | Some(b'\t') | Some(b'>')) || text.starts_with("/>")
}

/// The tag names that start an html block, in the order `binary_search` needs.
const HTML_BLOCK_TAGS: [&str; 62] = [
  "address",
  "article",
  "aside",
  "base",
  "basefont",
  "blockquote",
  "body",
  "caption",
  "center",
  "col",
  "colgroup",
  "dd",
  "details",
  "dialog",
  "dir",
  "div",
  "dl",
  "dt",
  "fieldset",
  "figcaption",
  "figure",
  "footer",
  "form",
  "frame",
  "frameset",
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "head",
  "header",
  "hr",
  "html",
  "iframe",
  "legend",
  "li",
  "link",
  "main",
  "menu",
  "menuitem",
  "nav",
  "noframes",
  "ol",
  "optgroup",
  "option",
  "p",
  "param",
  "search",
  "section",
  "summary",
  "table",
  "tbody",
  "td",
  "tfoot",
  "th",
  "thead",
  "title",
  "tr",
  "track",
  "ul",
];

// ==== tables ====

/// The ranges of the cells of a table row, not including its `|` separators.
///
/// Only a backslash keeps a `|` from separating cells, so one within a code
/// span separates them just the same.
fn table_cell_ranges<'b>(text: &str, bump: &'b Bump) -> BumpVec<'b, (usize, usize)> {
  let bytes = text.as_bytes();
  let mut ranges = BumpVec::new_in(bump);
  let mut start = if bytes.first() == Some(&b'|') { 1 } else { 0 };
  let mut index = start;

  while index < bytes.len() {
    match bytes[index] {
      b'\\' => index += 2,
      b'|' => {
        ranges.push((start, index));
        start = index + 1;
        index = start;
      }
      _ => index += 1,
    }
  }

  let trailing = text[start.min(text.len())..].trim_matches(SPACES);
  if !trailing.is_empty() {
    ranges.push((start, text.len()));
  }
  ranges
}

/// Whether the text holds a `|` that separates cells rather than one written
/// as part of a cell's content.
fn has_unescaped_pipe(text: &str) -> bool {
  let mut bytes = text.bytes();
  while let Some(byte) = bytes.next() {
    match byte {
      b'\\' => {
        bytes.next();
      }
      b'|' => return true,
      _ => {}
    }
  }
  false
}

/// Whether the text contains a `]:`, which every link reference definition
/// does. A `]` is rare enough in text that finding each one beats building a
/// substring searcher for each line.
fn contains_bracket_colon(text: &str) -> bool {
  let bytes = text.as_bytes();
  memchr::memchr_iter(b']', bytes).any(|index| bytes.get(index + 1) == Some(&b':'))
}

/// The column alignments of a table's delimiter row, when the text is one and
/// it has as many columns as the header line above it.
fn table_delimiter_row<'b>(text: &str, header: &str, bump: &'b Bump) -> Option<&'b [ColumnAlignment]> {
  // the cheap checks come first because this runs on the second line of every
  // paragraph, while a table's delimiter row is rare. A row with no `|` at all
  // would make a table out of any two lines of prose.
  if memchr::memchr(b'-', text.as_bytes()).is_none() || !has_unescaped_pipe(text) || !has_unescaped_pipe(header) {
    return None;
  }
  let cells = table_cell_ranges(text, bump);
  if cells.is_empty() || cells.len() != table_cell_ranges(header, bump).len() {
    return None;
  }

  let mut alignments = BumpVec::with_capacity_in(cells.len(), bump);
  for (start, end) in cells {
    let cell = text[start..end].trim_matches(SPACES);
    let left = cell.starts_with(':');
    let right = cell.ends_with(':');
    let dashes = cell.trim_matches(':');
    if dashes.is_empty() || !dashes.bytes().all(|b| b == b'-') {
      return None;
    }
    alignments.push(match (left, right) {
      (true, true) => ColumnAlignment::Center,
      (true, false) => ColumnAlignment::Left,
      (false, true) => ColumnAlignment::Right,
      (false, false) => ColumnAlignment::None,
    });
  }
  Some(alignments.into_bump_slice())
}

// ==== small helpers ====

fn skip_blank_lines(lines: &[ContentLine<'_>], index: usize) -> usize {
  let mut index = index;
  while index < lines.len() && lines[index].is_blank() {
    index += 1;
  }
  index
}

/// Splits a `[ ]` or `[x]` task list marker off the start of an item's content.
fn split_task_list_marker<'a>(content: Vec<ContentLine<'a>>) -> (Option<TaskListMarker>, Vec<ContentLine<'a>>) {
  let Some(first) = content.first() else {
    return (None, content);
  };
  if first.indent_columns() >= CODE_INDENT {
    return (None, content); // the line is code, whatever it holds
  }
  let trimmed = first.trimmed();
  let is_checked = match trimmed.text.as_bytes() {
    [b'[', b' ', b']', rest @ ..] if rest.first().is_none_or(|b| matches!(b, b' ' | b'\t')) => false,
    [b'[', b'x' | b'X', b']', rest @ ..] if rest.first().is_none_or(|b| matches!(b, b' ' | b'\t')) => true,
    _ => return (None, content),
  };

  let marker = TaskListMarker {
    span: Span::new(trimmed.start, trimmed.start + 3),
    is_checked,
  };
  let mut content = content;
  // the marker begins a paragraph, so what follows it on the line is that
  // paragraph's text whatever block it would start elsewhere, the way a lazy
  // line is read (ex. `- [ ] 1. step` is a task whose text is `1. step`,
  // rather than one holding a list). An html comment there is still read as
  // the html block it starts, however far it's indented, which is how it's
  // read once it's written a space after the marker: it isn't rendered either
  // way, and as a block an ignore comment there applies to the blocks below it
  let rest = trimmed.strip_bytes(3).strip_columns(1);
  content[0] = if rest.starts_with("<!--") {
    rest.trimmed()
  } else {
    rest.as_lazy()
  };
  (Some(marker), content)
}

/// The column Python-Markdown starts a list item's content at (and a
/// definition's, which it indents the same way), which is four columns past
/// where Python-Markdown starts the content of the container the list is in,
/// no matter how wide the item's marker is (ex. `    !!! note` beneath
/// `- item` is at the start of the item's content to Python-Markdown, though
/// it's two columns into it).
///
/// The column and the marker's indentation are measured from the start of the
/// container's lines, and `container_indent` is how far past that
/// Python-Markdown starts the container's content. A marker indented less than
/// that isn't one Python-Markdown would read as being within the container, so
/// it's measured from the start of the lines instead.
fn python_markdown_content_column(marker_indent: usize, container_indent: usize) -> usize {
  let container_start = if marker_indent >= container_indent {
    container_indent
  } else {
    0
  };
  container_start + CODE_INDENT
}

/// Whether a block of Python-Markdown's within a list item or definition is
/// written at the column Python-Markdown starts its content at: either it
/// starts the content being read from that column, or CommonMark starts the
/// content there already (ex. after `-   `).
fn uses_python_markdown_indent(
  children: &[Node<'_>],
  header_indent: usize,
  python_markdown_start: Option<usize>,
) -> bool {
  python_markdown_start.is_some()
    || header_indent == 0
      && children
        .iter()
        .any(|child| matches!(child, Node::PythonMarkdownBlock(_)))
}

/// A container's first child is written out beside its marker (ex. `- ` or
/// `: `), where the indentation an html block keeps for its first line stops
/// being indentation, so discard it in that case.
fn remove_indent_beside_marker(children: &mut [Node<'_>], source: &str) {
  let Some(Node::Html(html)) = children.first_mut() else {
    return;
  };
  let indent = {
    let text = html.span.text(source);
    text.len() - text.trim_start_matches(' ').len()
  };
  if indent == 0 {
    return;
  }
  html.span.start += indent;
  html.text = html.text.trim_start_matches(' ');
}

/// Splits the lists at the end of a list item's children off the rest of them,
/// since the formatter keeps those beside the rest rather than indenting them
/// further.
fn split_trailing_lists<'a>(children: &'a [Node<'a>]) -> (&'a [Node<'a>], &'a [Node<'a>]) {
  let first_trailing = children
    .iter()
    .rposition(|node| !matches!(node, Node::List(_)))
    .map(|index| index + 1)
    .unwrap_or(0);
  children.split_at(first_trailing)
}

// ==== reused buffers ====

// the lines a container gathers and the nodes a block list collects are kept in
// heap buffers that are reused between blocks and files, and only the nodes are
// copied into the arena, once they're all read, so the arena doesn't keep every
// size a list grew through -- the buffers are kept empty, with `'static` standing
// in for the lifetime of whichever file they're used for next
thread_local! {
  static LINE_BUFFERS: std::cell::RefCell<Vec<Vec<ContentLine<'static>>>> = const { std::cell::RefCell::new(Vec::new()) };
  static NODE_BUFFERS: std::cell::RefCell<Vec<Vec<Node<'static>>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn take_lines<'a>() -> Vec<ContentLine<'a>> {
  let lines = LINE_BUFFERS.with(|buffers| buffers.borrow_mut().pop());
  lines.map(recycle).unwrap_or_default()
}

fn give_lines(lines: Vec<ContentLine<'_>>) {
  let lines = recycle(lines);
  LINE_BUFFERS.with(|buffers| buffers.borrow_mut().push(lines));
}

fn take_nodes<'a>() -> Vec<Node<'a>> {
  let nodes = NODE_BUFFERS.with(|buffers| buffers.borrow_mut().pop());
  nodes.map(recycle).unwrap_or_default()
}

/// Moves the nodes into the arena at their final size and gives back the buffer.
fn finish_nodes<'a>(mut nodes: Vec<Node<'a>>, bump: &'a Bump) -> BumpVec<'a, Node<'a>> {
  let result = BumpVec::from_iter_in(nodes.drain(..), bump);
  let nodes = recycle(nodes);
  NODE_BUFFERS.with(|buffers| buffers.borrow_mut().push(nodes));
  result
}

/// Empties a buffer and reuses its memory for one of another lifetime.
///
/// Collecting a vector's own iterator back into a vector of the same layout
/// reuses its allocation, so this keeps the capacity without copying anything.
fn recycle<T, U>(buffer: Vec<T>) -> Vec<U> {
  buffer.into_iter().filter_map(|_| None).collect()
}

#[cfg(test)]
mod test {
  use super::*;

  #[test]
  fn recycle_keeps_memory() {
    let lines: Vec<ContentLine<'_>> = Vec::with_capacity(10);
    let ptr = lines.as_ptr() as usize;
    let lines: Vec<ContentLine<'static>> = recycle(lines);
    assert_eq!(lines.as_ptr() as usize, ptr);
    assert_eq!(lines.capacity(), 10);

    let nodes: Vec<Node<'_>> = Vec::with_capacity(10);
    let ptr = nodes.as_ptr() as usize;
    let nodes: Vec<Node<'static>> = recycle(nodes);
    assert_eq!(nodes.as_ptr() as usize, ptr);
    assert_eq!(nodes.capacity(), 10);
  }
}
