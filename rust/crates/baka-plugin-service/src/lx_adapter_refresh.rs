//! Refresh only mechanically generated LX wrappers, never arbitrary V2 scripts.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::borrow::Cow;

const HEADER: &str = "// @baka-provider 2\n";
const EXPORT: &str = "\nmodule.exports={manifest:";
const HANDLER: &str = ",handlers:{media:{resolve:createLegacyLxAdapter(";
const ADAPTER: &str = include_str!("lx_v2_adapter.js");

// Bundled desktop and mobile compatibility adapters. Both Git LF and Windows
// checkout CRLF forms have shipped; no user-controlled adapter code is trusted.
const HISTORICAL: &[&str] = &[
    "47ff3cf82c3532cc56524c46492111388630057ff65c081d3c2ebb69db0675b8",
    "82b573094eefbe1880e4f082f0ea469594ddeb29aba090ad588fd97cad4b38c8",
    "e9884caa1c0de63a28ae4e8d2589b38d21b1e3943ca53084d7c922d18d2639d8",
    "fe6f3407622e3b79171aa669b07fa144ba4d1616d1af2d501967c145a219e118",
    "9935e1d115c0a01bf5c98b9125164d8468e035726c5d0ce600cd70d301c2dc10",
    "9206af0d77bc4189fa3a62c16989fae87cdb1cdd465d11eac509bc973a4404e1",
    "06ea2ca28fae09e17683d25f7501c7e9986a045e928c0720e734e9e6fdd7fdd4",
    "4408ae456a4b35596a16540d7437e6b4a1907c985be62d87aa997a479b7ca327",
    "ab5cc0bd7f2b4aa705b5e45010337b6b8b42c9df46376e9026ca9e386c2080dc",
    "9c72c2a659ff251d6a29394d77f7e7a5c75b3639edf7e4323f2ca48c006b1eb2",
    "34962af04ffb79000099b4a4e5b63d6852aa3d4fcb4f0c3d1e7a9043a4ef4cb3",
    "18a9cf6bc82537c459b70fff0bd12af7aa956b65fd38a0420139d7ba6ed24d07",
];

fn json_value(source: &str) -> Option<(Value, &str)> {
    let mut values = serde_json::Deserializer::from_str(source).into_iter::<Value>();
    let value = values.next()?.ok()?;
    Some((value, &source[values.byte_offset()..]))
}

fn adapter_hash(adapter: &str) -> String {
    Sha256::digest(adapter.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn generated_suffix(source: &str) -> Option<(&str, &str)> {
    let body = source.strip_prefix(HEADER)?;
    let (adapter, suffix) = body.rsplit_once(EXPORT)?;
    let (manifest, rest) = json_value(suffix)?;
    if manifest["conversion"]["format"] != "lx-to-v2"
        || manifest["conversion"]["version"] != 1
        || baka_core::plugin_contract::PackageManifest::from_value(manifest).is_err()
    {
        return None;
    }
    let rest = rest.strip_prefix(HANDLER)?;
    let (original, rest) = json_value(rest)?;
    original.as_str()?;
    let (info, rest) = json_value(rest.strip_prefix(',')?)?;
    let info = info.as_object()?;
    if info.len() != 5
        || !["name", "author", "version", "description", "homepage"]
            .iter()
            .all(|key| info.get(*key).is_some_and(Value::is_string))
        || rest != ")}}};\n"
    {
        return None;
    }
    Some((adapter, suffix))
}

fn refresh_with<'a>(source: &'a str, historical: &[&str]) -> Cow<'a, str> {
    let Some((adapter, suffix)) = generated_suffix(source) else {
        return Cow::Borrowed(source);
    };
    if adapter == ADAPTER {
        return Cow::Borrowed(source);
    }
    let digest = adapter_hash(adapter);
    if !historical.contains(&digest.as_str()) {
        return Cow::Borrowed(source);
    }
    // Retain the entire export verbatim: identity, provenance, source JSON and
    // script info stay byte-for-byte identical. Inspection/lazy metadata caches
    // therefore retain the same manifest and need no invalidation.
    Cow::Owned(format!("{HEADER}{ADAPTER}{EXPORT}{suffix}"))
}

pub(crate) fn refresh(source: &str) -> Cow<'_, str> {
    refresh_with(source, HISTORICAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DESKTOP_ADAPTER_BEFORE: &str = include_str!("../../../../test/fixtures/lx-mobile/desktop-adapter-before.js");
    const MOBILE_ADAPTER_BEFORE: &str = include_str!("../../../../test/fixtures/lx-mobile/mobile-adapter-before-desktop-identity.js");

    const OLD: &str =
        "// historical bundled adapter fixture\nfunction createLegacyLxAdapter() {}\n";

    fn fixture(adapter: &str, original: &str) -> String {
        let manifest = json!({"apiVersion":2,"kind":"resolver","id":"org.baka.lx.fixture",
            "name":"Preserved","author":"Original author","version":"1.0.0",
            "sources":["qq.v1"],"capabilities":["media.resolve"],
            "conversion":{"format":"lx-to-v2","version":1,"originalId":"original-id"}});
        let info = json!({"name":"Original","author":"Original author","version":"v8",
            "description":"\nmodule.exports={manifest: and ,handlers:{media:{resolve:createLegacyLxAdapter(","homepage":""});
        format!(
            "{HEADER}{adapter}{EXPORT}{manifest}{HANDLER}{},{info})}}}}}};\n",
            serde_json::to_string(original).unwrap()
        )
    }

    fn refresh_old(source: &str) -> Cow<'_, str> {
        let hash = adapter_hash(OLD);
        refresh_with(source, &[hash.as_str()])
    }

    #[test]
    fn shipped_desktop_adapters_refresh_without_changing_export() {
        assert_eq!(adapter_hash(DESKTOP_ADAPTER_BEFORE), "47ff3cf82c3532cc56524c46492111388630057ff65c081d3c2ebb69db0675b8");
        for adapter in [DESKTOP_ADAPTER_BEFORE.to_owned(), DESKTOP_ADAPTER_BEFORE.replace('\n', "\r\n")] {
            let source = fixture(&adapter, "unchanged original LX source");
            let refreshed = refresh(&source);
            assert_eq!(refreshed, fixture(ADAPTER, "unchanged original LX source"));
            let modified = fixture(&(adapter + "// user modification\n"), "unchanged original LX source");
            assert!(matches!(refresh(&modified), Cow::Borrowed(_)));
        }
    }

    #[test]
    fn shipped_mobile_adapters_refresh_without_changing_export() {
        assert_eq!(adapter_hash(MOBILE_ADAPTER_BEFORE), "34962af04ffb79000099b4a4e5b63d6852aa3d4fcb4f0c3d1e7a9043a4ef4cb3");
        let original = "/* original mobile-compatible source */\nlx.on('request',()=>lx.env);";
        for adapter in [MOBILE_ADAPTER_BEFORE.to_owned(), MOBILE_ADAPTER_BEFORE.replace('\n', "\r\n")] {
            let source = fixture(&adapter, original);
            let refreshed = refresh(&source);
            assert!(matches!(refreshed, Cow::Owned(_)));
            assert_eq!(refreshed, fixture(ADAPTER, original));
            assert_eq!(generated_suffix(&refreshed).unwrap().1, generated_suffix(&source).unwrap().1);
            let modified = fixture(&(adapter + "// user modification\n"), original);
            assert!(matches!(refresh(&modified), Cow::Borrowed(_)));
        }
    }

    #[test]
    fn replaces_only_known_adapter_and_preserves_original_and_manifest() {
        let original = "/* 🐈 */\nconst text='\\nmodule.exports={manifest:';\n// ,handlers:{media:{resolve:createLegacyLxAdapter(\nconst escaped='\\\"';";
        let old = fixture(OLD, original);
        let updated = refresh_old(&old);
        assert!(matches!(updated, Cow::Owned(_)));
        assert_eq!(updated, fixture(ADAPTER, original));
        let (_, suffix) = generated_suffix(&updated).unwrap();
        let (_, rest) = json_value(suffix).unwrap();
        let (extracted, _) = json_value(rest.strip_prefix(HANDLER).unwrap()).unwrap();
        assert_eq!(extracted, original);
        assert!(matches!(refresh(&updated), Cow::Borrowed(_)));
    }

    #[test]
    fn arbitrary_v2_scripts_and_unknown_adapter_remain_unchanged() {
        for source in [
            "// @baka-provider 2\nmodule.exports={manifest:{},handlers:{}};".to_owned(),
            fixture(
                "function createLegacyLxAdapter() { throw Error('custom'); }",
                "lx.send('inited',{})",
            ),
            fixture(OLD, "lx.send('inited',{})"),
        ] {
            assert!(matches!(refresh(&source), Cow::Borrowed(_)));
        }
    }

    #[tokio::test]
    async fn refreshed_wrapper_executes_unchanged_lx_in_current_host() {
        use baka_plugin_host::PluginHost;
        let original = "lx.on('request',()=> 'https://fixture.invalid/refreshed');lx.send('inited',{sources:{wy:{type:'music',actions:['musicUrl'],qualitys:['128k']}}});";
        let source = fixture(OLD, original);
        let refreshed = refresh_old(&source);
        let host = PluginHost::new("org.baka.lx.fixture").await.unwrap();
        host.load_v2_script(&refreshed).await.unwrap();
        let result = host.call_entry("media.resolve", &[json!({"quality":"128k","context":{"protocol":"lx","source":"wy","musicInfo":{"songmid":42}}})]).await.unwrap();
        assert_eq!(result["url"], "https://fixture.invalid/refreshed");
        host.shutdown();
    }

    #[tokio::test]
    async fn shipped_mobile_wrapper_executes_with_desktop_identity_after_refresh() {
        use baka_plugin_host::PluginHost;
        let original = "if(lx.env!=='desktop')throw Error('desktop identity missing');lx.on('request',()=>({data:{url:'https://fixture.invalid/desktop-identity',eKey:'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',format:'mflac'}}));lx.send('inited',{sources:{tx:{type:'music',actions:['musicUrl'],qualitys:['flac']}}});";
        for adapter in [MOBILE_ADAPTER_BEFORE.to_owned(), MOBILE_ADAPTER_BEFORE.replace('\n', "\r\n")] {
            let source = fixture(&adapter, original);
            let refreshed = refresh(&source);
            let host = PluginHost::new("org.baka.lx.fixture").await.unwrap();
            host.load_v2_script(&refreshed).await.unwrap();
            let result = host.call_entry("media.resolve", &[json!({"quality":"flac","context":{"protocol":"lx","source":"qq","musicInfo":{"songmid":42}}})]).await.unwrap();
            assert_eq!(result["url"], "https://fixture.invalid/desktop-identity");
            assert_eq!(result["ekey"], "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
            assert_eq!(result["format"], "mflac");
            host.shutdown();
        }
    }

    #[test]
    fn malformed_or_modified_export_remains_unchanged() {
        let valid = fixture(OLD, "unchanged");
        for source in [
            valid.replace("lx-to-v2", "ordinary"),
            valid.replace("\"apiVersion\":2", "\"apiVersion\":1"),
            valid.replace("(\"unchanged\",", "(null,"),
            valid.replace("\"homepage\":\"\"", "\"homepage\":null"),
            valid.replace("manifest:{", "manifest:("),
            format!("{valid}throw Error('trailing code');"),
            valid.trim_end().to_owned(),
            format!("\u{feff}{valid}"),
        ] {
            assert!(
                matches!(refresh_old(&source), Cow::Borrowed(_)),
                "modified wrapper accepted"
            );
        }
    }
}
