//! M1 acceptance tests for V2 plugin multi-category search (`music`, `album`,
//! `artist`, `sheet`, `lyric`) and error propagation.

use baka_plugin_service::{LoadPluginRequest, PluginService, SearchRequest};
use serde_json::json;
use std::path::PathBuf;

const MULTI_CATEGORY_PROVIDER: &str = r#"// @baka-provider 2
const manifest = {
  apiVersion: 2,
  kind: "provider",
  sourceId: "mock.search.v1",
  id: "cc.baka.mock.search",
  name: "Mock Multi-Category Provider",
  author: "BakaMusic",
  version: "1.0.0",
  supportedSearchType: ["music", "album", "artist", "sheet", "lyric"],
  capabilities: ["search"]
};

const handlers = {
  search: async (req) => {
    if (req.query === "__fail__") {
      throw Object.assign(new Error("Upstream search unavailable"), {
        code: "temporary_unavailable"
      });
    }
    const page = req.cursor ? Number(req.cursor.replace("p:", "")) : 1;
    const limit = req.limit || 30;
    const item = {
      id: req.kind + "-" + page + "-1",
      title: req.query + " " + req.kind,
      name: req.query + " " + req.kind,
      kind: req.kind,
      receivedLimit: limit
    };
    return {
      items: [item],
      nextCursor: page < 2 ? "p:" + (page + 1) : null,
      total: 2
    };
  }
};

module.exports = { manifest, handlers };
"#;

#[tokio::test]
async fn search_supports_all_five_categories_with_default_limit_30_and_pagination() {
    let service = PluginService::new();
    let dir = tempfile::tempdir().unwrap();
    let desc = service
        .load(LoadPluginRequest {
            plugin_id: "cc.baka.mock.search".into(),
            code: MULTI_CATEGORY_PROVIDER.into(),
            settings: json!({}),
            storage_root: dir.path().to_path_buf(),
            proxy_url: None,
        })
        .await
        .unwrap();

    // Provider does NOT declare `collections.members`, yet must remain searchable across all kinds.
    assert_eq!(desc.manifest["capabilities"], json!(["search"]));

    for kind in ["music", "album", "artist", "sheet", "lyric"] {
        let first = service
            .search(SearchRequest {
                plugin_id: "cc.baka.mock.search".into(),
                query: "周杰伦".into(),
                kind: kind.into(),
                cursor: None,
                limit: None,
                context: None,
            })
            .await
            .unwrap();
        let items = first["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["receivedLimit"], 30);
        let next_cursor = first["nextCursor"].as_str().unwrap().to_owned();

        let second = service
            .search(SearchRequest {
                plugin_id: "cc.baka.mock.search".into(),
                query: "周杰伦".into(),
                kind: kind.into(),
                cursor: Some(next_cursor),
                limit: None,
                context: None,
            })
            .await
            .unwrap();
        assert_eq!(second["items"].as_array().unwrap().len(), 1);
        assert!(second["nextCursor"].is_null());
    }
}

#[tokio::test]
async fn search_propagates_typed_errors_instead_of_empty_results() {
    let service = PluginService::new();
    let dir = tempfile::tempdir().unwrap();
    service
        .load(LoadPluginRequest {
            plugin_id: "cc.baka.mock.search".into(),
            code: MULTI_CATEGORY_PROVIDER.into(),
            settings: json!({}),
            storage_root: dir.path().to_path_buf(),
            proxy_url: None,
        })
        .await
        .unwrap();

    let err = service
        .search(SearchRequest {
            plugin_id: "cc.baka.mock.search".into(),
            query: "__fail__".into(),
            kind: "album".into(),
            cursor: None,
            limit: None,
            context: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, "plugin_failure");
    assert_eq!(err.failure_code.as_deref(), Some("temporary_unavailable"));
}

/// Live verification against external `baka-plugins` V2 providers.
/// Run with:
/// `BAKA_PLUGINS_DIR=D:\Github\Music\baka-plugins\plugins cargo test -p baka-plugin-service --test v2_search_categories live_baka_plugins_search_categories -- --ignored --nocapture`
#[tokio::test]
#[ignore = "requires live network and local baka-plugins checkout"]
async fn live_baka_plugins_search_categories() {
    let plugins_dir = PathBuf::from(
        std::env::var("BAKA_PLUGINS_DIR")
            .unwrap_or_else(|_| r"D:\Github\Music\baka-plugins\plugins".into()),
    );
    let proxy_url = std::env::var("BAKA_TEST_PROXY").ok();

    let service = PluginService::new();
    let dir = tempfile::tempdir().unwrap();

    for file in ["qq.js", "wy.js", "kw.js", "kg.js", "mg.js", "soda.js"] {
        let path = plugins_dir.join(file);
        if !path.is_file() {
            println!("[skip] missing {}", path.display());
            continue;
        }
        let code = std::fs::read_to_string(&path).unwrap();
        let inspected = service.inspect(&code, json!({})).await.unwrap();
        service
            .load(LoadPluginRequest {
                plugin_id: inspected.id.clone(),
                code,
                settings: json!({}),
                storage_root: dir.path().to_path_buf(),
                proxy_url: proxy_url.clone(),
            })
            .await
            .unwrap();

        let supported: Vec<String> = inspected.manifest["supportedSearchType"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();

        for kind in ["music", "album", "artist", "sheet"] {
            if !supported.iter().any(|k| k == kind) {
                continue;
            }
            match service
                .search(SearchRequest {
                    plugin_id: inspected.id.clone(),
                    query: "周杰伦".into(),
                    kind: kind.into(),
                    cursor: None,
                    limit: Some(30),
                    context: None,
                })
                .await
            {
                Ok(page) => {
                    let count = page["items"].as_array().map(|a| a.len()).unwrap_or(0);
                    println!("[ok] {} ({file}) kind={kind}: {count} items", inspected.id);
                    assert!(
                        count > 0,
                        "expected non-empty search results for {} ({file}) kind={kind}",
                        inspected.id
                    );
                }
                Err(err) => {
                    panic!(
                        "[err] {} ({file}) kind={kind} failed: code={} failure={:?} msg={}",
                        inspected.id, err.code, err.failure_code, err.message
                    );
                }
            }
        }
    }
}
