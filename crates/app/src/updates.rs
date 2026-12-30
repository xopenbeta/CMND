//! Checks the project's GitHub Releases for a newer version.

use std::time::Duration;

use semver::Version;
use serde_json::Value;

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/xopenbeta/CMND/releases/latest";

/// A newer release that the footer should point at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
}

/// Queries GitHub's latest release. Network and API failures are intentionally
/// silent: a monitor should never nag the user because it is offline.
pub fn check_for_update(current: &str) -> Option<UpdateInfo> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .user_agent(&format!("CMND/{current}"))
        .build();
    let response = agent
        .get(LATEST_RELEASE_URL)
        .set("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let body = response.into_string().ok()?;
    parse_latest_release(&body, current)
}

fn parse_latest_release(body: &str, current: &str) -> Option<UpdateInfo> {
    let release: Value = serde_json::from_str(body).ok()?;
    if release.get("draft").and_then(Value::as_bool) == Some(true)
        || release.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let tag = release.get("tag_name")?.as_str()?;
    let url = release.get("html_url")?.as_str()?;
    let version = tag.trim_start_matches('v');
    is_newer(current, version).then(|| UpdateInfo {
        version: version.to_string(),
        url: url.to_string(),
    })
}

fn is_newer(current: &str, tag: &str) -> bool {
    let (Ok(current), Ok(latest)) = (Version::parse(current), Version::parse(tag)) else {
        return false;
    };
    latest > current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semantic_versions() {
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.0.9"));
        assert!(is_newer("0.1.0", "0.2.0"));
        assert!(is_newer("0.1.0", "1.0.0"));
        assert!(!is_newer("0.1.0", "development"));
    }

    #[test]
    fn parses_a_new_release_and_ignores_the_current_one() {
        let release = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/xopenbeta/CMND/releases/tag/v0.2.0",
            "draft": false,
            "prerelease": false
        }"#;
        let update = parse_latest_release(release, "0.1.0").expect("update");
        assert_eq!(update.version, "0.2.0");
        assert_eq!(
            update.url,
            "https://github.com/xopenbeta/CMND/releases/tag/v0.2.0"
        );
        assert!(parse_latest_release(release, "0.2.0").is_none());
    }

    #[test]
    fn ignores_draft_and_prerelease_releases() {
        let draft = r#"{"tag_name":"v0.2.0","html_url":"https://example.com","draft":true}"#;
        let prerelease =
            r#"{"tag_name":"v0.2.0","html_url":"https://example.com","prerelease":true}"#;
        assert!(parse_latest_release(draft, "0.1.0").is_none());
        assert!(parse_latest_release(prerelease, "0.1.0").is_none());
    }
}
