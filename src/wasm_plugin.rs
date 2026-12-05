use std::path::PathBuf;

use dprint_core::configuration::ConfigKeyMap;
use dprint_core::configuration::GlobalConfiguration;
use dprint_core::generate_plugin_code;
use dprint_core::plugins::decode_file_bytes;
use dprint_core::plugins::CheckConfigUpdatesMessage;
use dprint_core::plugins::ConfigChange;
use dprint_core::plugins::ConfigChangeKind;
use dprint_core::plugins::FileEncoding;
use dprint_core::plugins::FileMatchingInfo;
use dprint_core::plugins::FormatError as CoreFormatError;
use dprint_core::plugins::FormatRange;
use dprint_core::plugins::FormatResult;
use dprint_core::plugins::PluginInfo;
use dprint_core::plugins::PluginResolveConfigurationResult;
use dprint_core::plugins::SyncFormatRequest;
use dprint_core::plugins::SyncHostFormatRequest;
use dprint_core::plugins::SyncPluginHandler;

use super::configuration::get_config_key_renames;
use super::configuration::resolve_config;
use super::configuration::Configuration;

struct MarkdownPluginHandler;

impl SyncPluginHandler<Configuration> for MarkdownPluginHandler {
  fn resolve_config(
    &mut self,
    config: ConfigKeyMap,
    global_config: &GlobalConfiguration,
  ) -> PluginResolveConfigurationResult<Configuration> {
    let config = resolve_config(config, global_config);
    PluginResolveConfigurationResult {
      config: config.config,
      diagnostics: config.diagnostics,
      file_matching: FileMatchingInfo {
        // Markdown extensions: markdown, mdown, mkdn, mdwn, mkd, md
        // ref: https://superuser.com/questions/249436/file-extension-for-markdown-files/285878#285878
        // ref: https://github.com/denoland/deno_registry2/issues/206
        file_extensions: vec![
          "md".to_string(),
          "mkd".to_string(),
          "mdwn".to_string(),
          "mkdn".to_string(),
          "mdown".to_string(),
          "markdown".to_string(),
        ],
        file_names: vec![],
        additive: false,
      },
    }
  }

  fn check_config_updates(&self, message: CheckConfigUpdatesMessage) -> Result<Vec<ConfigChange>, CoreFormatError> {
    let mut changes = Vec::new();
    for rename in get_config_key_renames(&message.config) {
      if let Some(value) = rename.value {
        changes.push(ConfigChange {
          path: vec![rename.new_key.to_string().into()],
          kind: ConfigChangeKind::Add(value),
        });
      }
      changes.push(ConfigChange {
        path: vec![rename.old_key.to_string().into()],
        kind: ConfigChangeKind::Remove,
      });
    }
    Ok(changes)
  }

  fn plugin_info(&mut self) -> PluginInfo {
    let version = env!("CARGO_PKG_VERSION").to_string();
    PluginInfo {
      name: env!("CARGO_PKG_NAME").to_string(),
      version: version.clone(),
      config_key: "markdown".to_string(),
      help_url: "https://dprint.dev/plugins/markdown".to_string(),
      config_schema_url: format!(
        "https://plugins.dprint.dev/dprint/dprint-plugin-markdown/{}/schema.json",
        version
      ),
      update_url: Some("https://plugins.dprint.dev/dprint/dprint-plugin-markdown/latest.json".to_string()),
      supports_range_formatting: true,
      skip_stable_format: false,
    }
  }

  fn license_text(&mut self) -> String {
    std::str::from_utf8(include_bytes!("../LICENSE")).unwrap().into()
  }

  fn format(
    &mut self,
    request: SyncFormatRequest<Configuration>,
    mut format_with_host: impl FnMut(SyncHostFormatRequest) -> FormatResult,
  ) -> FormatResult {
    let (file_text, encoding) = decode_file_bytes(request.file_bytes)?;
    let config = request.config.clone();
    let format_code_block_text = |tag: &str, file_text: &str, line_width: u32| {
      if let Some(ext) = tag_to_extension(tag, &config) {
        let file_path = PathBuf::from(format!("file.{}", ext));
        let mut additional_config = ConfigKeyMap::new();
        additional_config.insert("lineWidth".into(), (line_width as i32).into());
        if let Some(use_tabs) = config.code_block_use_tabs {
          additional_config.insert("useTabs".into(), use_tabs.into());
        }
        if let Some(indent_width) = config.code_block_indent_width {
          additional_config.insert("indentWidth".into(), (indent_width as i32).into());
        }
        let request = SyncHostFormatRequest {
          file_path: &file_path,
          file_bytes: file_text.as_bytes(),
          range: FormatRange::None,
          override_config: &additional_config,
        };
        let result = format_with_host(request);
        match result {
          Ok(Some(bytes)) => Ok(Some(String::from_utf8(bytes)?)),
          Ok(None) => Ok(None),
          Err(err) => Err(super::FormatError::CodeBlock(err.into())),
        }
      } else {
        Ok(None)
      }
    };
    let range = request.range.map(|range| encoding.text_range(&file_text, range));
    // formatting the whole file removes a UTF-8 byte order mark, but formatting a range
    // only changes the range
    let removes_utf8_bom = range.is_none() && encoding == FileEncoding::Utf8Bom;
    let result = match range {
      Some(range) => crate::format_range::format_text_range(
        &file_text,
        range,
        request.config,
        request.arena_pool,
        format_code_block_text,
      ),
      None => crate::format_text::format_text(&file_text, request.config, request.arena_pool, format_code_block_text),
    }
    .map_err(CoreFormatError::new)?;
    if removes_utf8_bom {
      // the file changes even when the text is already formatted, since the mark is removed
      return Ok(Some(FileEncoding::Utf8.encode(result.unwrap_or(file_text))));
    }
    return Ok(result.map(|text| encoding.encode(text)));

    fn tag_to_extension<'a>(tag: &str, config: &'a Configuration) -> Option<&'a str> {
      let tag_lower = tag.trim().to_lowercase();

      // a tag the configuration maps takes precedence over the built-in ones
      if let Some(ext) = config.tags.get(&tag_lower) {
        return Some(ext);
      }

      crate::code_block_tags::tag_to_extension(&tag_lower)
    }
  }
}

generate_plugin_code!(MarkdownPluginHandler, MarkdownPluginHandler);
