//! The release asset CDN is independent of the unauthenticated REST API
//! quota. A normal check is one small static download, including ancestry.
//! The API remains available during migration and for older local builds.
use super::*;
use ureq::http::{HeaderMap, StatusCode};

const INDEX: &str =
    "https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.updates.json";
const MAX_INDEX: u64 = 96 << 10;

#[derive(Deserialize)]
struct Manifest {
    version: u32,
    repository: String,
    ancestors: Vec<String>,
    release: Metadata,
}

fn parse(data: &[u8], format: Format, current: &str) -> Result<(Release, bool)> {
    ensure!(data.len() as u64 <= MAX_INDEX, "Oversized update manifest");
    let index: Manifest = serde_json::from_slice(data)?;
    ensure!(
        index.version == 1
            && index.repository.eq_ignore_ascii_case("Jaycadox/newfm")
            && index.ancestors.len() <= 512
            && index.ancestors.iter().all(|id| hex(id, 40))
            && index
                .release
                .body
                .lines()
                .any(|l| l.starts_with("<!-- newfm-v1 ")),
        "Invalid update manifest"
    );
    let item = Release::from_metadata(index.release, format)?;
    ensure!(
        !index.ancestors.contains(&item.revision),
        "Invalid release ancestry"
    );
    let newer = index
        .ancestors
        .iter()
        .any(|id| id.eq_ignore_ascii_case(current));
    Ok((item, newer))
}

pub(super) fn fetch(url: &str) -> Result<Vec<u8>> {
    let direct = url == INDEX;
    let limit = if direct { MAX_INDEX } else { 1 << 20 };
    let request = client(if direct { 12 } else { 20 }).get(url);
    let now = std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs();
    let request = if direct {
        // GitHub can cache a redirect to the previous generation even
        // after the new rolling asset is visible on the release page.
        request
            .query("check", now.to_string())
            .header("Cache-Control", "no-cache")
    } else {
        request
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    };
    let mut response = request
        .config()
        .http_status_as_error(false)
        .build()
        .call()
        .context("Could not check GitHub")?;
    check_status(response.status(), response.headers(), now)?;
    let mut data = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "Release metadata is too large");
    Ok(data)
}

fn check_status(status: StatusCode, headers: &HeaderMap, now: u64) -> Result<()> {
    let number = |key: &str| headers.get(key)?.to_str().ok()?.parse::<u64>().ok();
    let retry = number("retry-after");
    if status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && (retry.is_some() || number("x-ratelimit-remaining") == Some(0)))
    {
        if let Some(seconds) = retry
            .or_else(|| number("x-ratelimit-reset")?.checked_sub(now))
            .filter(|seconds| *seconds > 0)
        {
            bail!(
                "GitHub’s request limit was reached. Retry in {} min.",
                seconds.div_ceil(60)
            );
        }
        bail!("GitHub’s request limit was reached. Try again later.");
    }
    ensure!(
        status == StatusCode::OK,
        "Could not check GitHub · {status}"
    );
    Ok(())
}

pub(super) fn latest(
    format: Format,
    current: &str,
    prior_builds: &str,
    mut get: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Option<Release>> {
    let (item, newer) = match get(INDEX).and_then(|data| parse(&data, format, current)) {
        Ok(value) => value,
        Err(_) => {
            let data = get(&format!("{API}/releases/tags/preview"))?;
            (Release::parse(&data, format)?, false)
        }
    };
    if item.revision.eq_ignore_ascii_case(current)
        || prior_builds
            .split_ascii_whitespace()
            .any(|id| item.revision.eq_ignore_ascii_case(id))
    {
        return Ok(None);
    }
    // Absence from bounded history does not establish ordering. A developer
    // checkout can be ahead of the release or on a different branch.
    if !newer && hex(current, 40) {
        #[derive(Deserialize)]
        struct Comparison {
            status: String,
        }
        let bytes = get(&format!(
            "{API}/compare/{current}...{}?per_page=1&page=2",
            item.revision
        ))?;
        match serde_json::from_slice::<Comparison>(&bytes)?
            .status
            .as_str()
        {
            "behind" | "identical" => return Ok(None),
            "ahead" => {}
            _ => bail!("The local build and release have different histories"),
        }
    }
    Ok(Some(item))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json, to_vec};

    #[test]
    fn throttle_reports_retry_time_without_misclassifying_access_errors() {
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-reset", "610".parse().unwrap());
        let error = |code, h: &HeaderMap| check_status(code, h, 490).unwrap_err().to_string();
        assert!(error(StatusCode::FORBIDDEN, &headers).contains("403"));
        headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        assert!(error(StatusCode::FORBIDDEN, &headers).contains("2 min"));
        headers.insert("retry-after", "16".parse().unwrap());
        assert!(error(StatusCode::TOO_MANY_REQUESTS, &headers).contains("1 min"));
        assert!(check_status(StatusCode::OK, &headers, 490).is_ok());
    }

    fn index() -> Value {
        let mut release = crate::update::tests::release();
        release["body"] = json!(format!(
            "Built from {}. Preview\n\n<!-- newfm-v1 {} {} -->\n",
            "a".repeat(40),
            "c".repeat(64),
            "b".repeat(64),
        ));
        json!({
            "version": 1, "repository": "Jaycadox/newfm",
            "ancestors": ["d".repeat(40), "e".repeat(40)], "release": release,
        })
    }

    #[test]
    fn current_and_earlier_builds_need_no_api_quota() -> Result<()> {
        let data = to_vec(&index())?;
        for (format, size) in [(Format::AppImage, 1123), (Format::Native, 632)] {
            for current in ["a", "d", "e"] {
                let mut requests = 0;
                let offer = latest(format, &current.repeat(40), "", |url| {
                    requests += 1;
                    assert_eq!(url, INDEX);
                    Ok(data.clone())
                })?;
                assert_eq!(requests, 1);
                if current == "a" {
                    assert!(offer.is_none());
                } else {
                    let item = offer.unwrap();
                    assert_eq!((item.format, item.size), (format, size));
                    assert_eq!(item.revision, "a".repeat(40));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn checkout_ahead_of_release_needs_no_api_comparison() -> Result<()> {
        let history = format!("{} {} {}", "b".repeat(40), "a".repeat(40), "c".repeat(40));
        let result = latest(Format::Native, &"f".repeat(40), &history, |url| {
            assert_eq!(url, INDEX);
            Ok(to_vec(&index())?)
        })?;
        assert!(result.is_none());
        Ok(())
    }

    #[test]
    fn missing_or_inconsistent_index_retries_with_release_api() -> Result<()> {
        let manifest = index();
        let api = to_vec(&manifest["release"])?;
        let mut bad = vec![
            vec![],
            b"<html>".to_vec(),
            vec![b' '; MAX_INDEX as usize + 1],
        ];
        for (path, change) in [
            ("/version", json!(2)),
            ("/repository", json!("other/newfm")),
            ("/ancestors", json!(vec!["e".repeat(40); 513])),
            ("/ancestors/1", json!("oops")),
            ("/ancestors/1", json!("a".repeat(40))),
            (
                "/release/body",
                json!(format!("Built from {}.", "a".repeat(40))),
            ),
            (
                "/release/assets/0/digest",
                json!(format!("sha256:{}", "8".repeat(64))),
            ),
            ("/release/assets/0/state", json!("new")),
        ] {
            let mut broken = manifest.clone();
            *broken.pointer_mut(path).unwrap() = change;
            bad.push(to_vec(&broken)?);
        }
        let current = "d".repeat(40);
        for data in bad {
            let mut urls = vec![];
            let result = latest(Format::Native, &current, "", |url| {
                urls.push(url.to_owned());
                match urls.len() {
                    1 if data.is_empty() => bail!("404"),
                    1 => Ok(data.clone()),
                    2 => Ok(api.clone()),
                    3 => Ok(to_vec(&json!({"status":"ahead"}))?),
                    _ => panic!("unexpected request"),
                }
            })?;
            assert_eq!(result.unwrap().sha256, "b".repeat(64));
            assert_eq!(
                urls,
                [
                    INDEX.to_owned(),
                    format!("{API}/releases/tags/preview"),
                    format!(
                        "{API}/compare/{current}...{}?per_page=1&page=2",
                        "a".repeat(40)
                    ),
                ]
            );
        }
        Ok(())
    }

    #[test]
    fn unknown_builds_require_a_confirmed_upgrade() {
        for status in ["ahead", "behind", "identical", "diverged", "429"] {
            let result = latest(Format::AppImage, &"f".repeat(40), "", |url| {
                if url == INDEX {
                    return Ok(to_vec(&index())?);
                }
                assert!(url.starts_with(&format!("{API}/compare/")));
                if status == "429" {
                    bail!("GitHub’s request limit was reached");
                }
                Ok(to_vec(&json!({"status":status}))?)
            });
            match status {
                "ahead" => assert!(result.unwrap().is_some()),
                "behind" | "identical" => assert!(result.unwrap().is_none()),
                _ => assert!(result.is_err()),
            }
        }
    }

    #[test]
    fn direct_metadata_preserves_verified_range_selection() -> Result<()> {
        if !hex(REVISION, 40) || REVISION == "a".repeat(40) {
            return Ok(());
        }
        let mut manifest = index();
        manifest["ancestors"] = json!([REVISION]);
        let sha = "9".repeat(64);
        let patches = json!([["native", REVISION, "a".repeat(40), 100, sha]]);
        let release = &mut manifest["release"];
        release["assets"].as_array_mut().unwrap().push(json!({
            "name": patches::FILE, "state":"uploaded","size":100,"digest":format!("sha256:{sha}"),
        }));
        release["body"] = json!(format!(
            "{}<!-- newfm-bundle-v2 {sha} {patches} -->",
            release["body"].as_str().unwrap()
        ));
        let expected = Release::parse(&to_vec(release)?, Format::Native)?;
        let item = latest(Format::Native, REVISION, "", |url| {
            assert_eq!(url, INDEX);
            Ok(to_vec(&manifest)?)
        })?
        .unwrap();
        assert_eq!(item, expected);
        assert_eq!(item.download_size(), 100);
        Ok(())
    }
}
