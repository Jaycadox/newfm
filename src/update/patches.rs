//! Only accept links between full Git revisions on this release channel.
//! One fixed asset contains independent zstd streams. The release notes
//! carry a digest-bound table of byte lengths, never a URL or pathname.
use super::*;
use std::collections::HashMap;

const HOPS: usize = 10;
const MAX_PATCH: u64 = 48 << 20;
const MAX_CHAIN: u64 = 96 << 20;
const MAX_BUNDLE: u64 = 384 << 20;
pub(super) const FILE: &str = "NewFM-x86_64.updates";
pub(super) const SEGMENTS: usize = 8;
const PREFIX_LEN: usize = (SEGMENTS - 1) * 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Bundle {
    pub size: u64,
    pub sha256: String,
    // Seven cumulative SHA-256 checkpoints for the chosen final link.
    // The eighth is already in Patch. Older bundles have no checkpoints.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefixes: String,
}

impl Bundle {
    fn valid(&self) -> bool {
        (1..=MAX_BUNDLE).contains(&self.size)
            && hex(&self.sha256, 64)
            && (self.prefixes.is_empty() || hex(&self.prefixes, PREFIX_LEN))
    }

    // The optional acceleration table may be absent, stale or malformed.
    // In any of those cases we still check the patch as a whole.
    fn checkpoints(&self, body: &str, last: &Patch) -> Option<String> {
        let mut markers = body
            .lines()
            .filter_map(|s| s.strip_prefix("<!-- newfm-prefixes-v1 "));
        let (digest, data) = markers.next()?.strip_suffix(" -->")?.split_once(' ')?;
        if markers.next().is_some()
            || digest != self.sha256
            || data.len() > 24 << 10
            || last.size < SEGMENTS as u64
        {
            return None;
        }
        let table: HashMap<&str, &str> = serde_json::from_str(data).ok()?;
        let value = table.get(last.sha256.as_str())?;
        hex(value, PREFIX_LEN).then(|| (*value).to_owned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Patch {
    pub offset: u64,
    pub from: String,
    pub to: String,
    pub size: u64,
    pub sha256: String,
}

impl Format {
    fn slug(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::AppImage => "appimage",
        }
    }
}
impl Patch {
    fn valid(&self) -> bool {
        hex(&self.from, 40)
            && hex(&self.to, 40)
            && self.from != self.to
            && hex(&self.sha256, 64)
            && (1..=MAX_PATCH).contains(&self.size)
    }
}

// An invalid, stale or incomplete table disables the optimization only.
// Binding to the GitHub asset digest avoids mixing release generations.
fn directory(assets: &[Asset], body: &str, format: Format) -> Option<(Bundle, Vec<Patch>)> {
    let mut files = assets.iter().filter(|asset| asset.name == FILE);
    let file = files.next()?;
    if files.next().is_some() || file.state != "uploaded" {
        return None;
    }
    let mut markers = body
        .lines()
        .filter_map(|s| s.strip_prefix("<!-- newfm-bundle-v2 "));
    let (digest, index) = markers.next()?.strip_suffix(" -->")?.split_once(' ')?;
    let bundle = Bundle {
        size: file.size,
        sha256: digest.to_owned(),
        prefixes: String::new(),
    };
    if markers.next().is_some()
        || !bundle.valid()
        || index.len() > 16384
        || file.digest.as_deref()?.strip_prefix("sha256:")? != digest
    {
        return None;
    }
    #[derive(Deserialize)]
    struct Row(String, String, String, u64, String);
    let rows: Vec<Row> = serde_json::from_str(index).ok()?;
    if rows.len() > 2 * (2 * HOPS - 1) {
        return None;
    }
    let mut edges = vec![];
    let mut offset = 0;
    for Row(kind, from, to, size, sha256) in rows {
        let edge = Patch {
            offset,
            from,
            to,
            size,
            sha256,
        };
        if !edge.valid() || !matches!(kind.as_str(), "native" | "appimage") {
            return None;
        }
        offset = offset.checked_add(size)?;
        if kind == format.slug() {
            edges.push(edge);
        }
    }
    (offset == bundle.size).then_some((bundle, edges))
}

pub(super) fn route(
    assets: &[Asset],
    body: &str,
    format: Format,
    from: &str,
    to: &str,
    full: u64,
) -> (Option<Bundle>, Vec<Patch>) {
    if !hex(from, 40) || from == to || assets.len() > 256 {
        return Default::default();
    }
    let Some((mut bundle, edges)) = directory(assets, body, format) else {
        return Default::default();
    };
    let path = choose(&edges, from, to, full);
    if let Some(last) = path.last() {
        bundle.prefixes = bundle.checkpoints(body, last).unwrap_or_default();
    }
    ((!path.is_empty()).then_some(bundle), path)
}

// Positive costs and at most ten transitions. Prefer fewer requests for
// equally small paths, and prefer a full download to a longer transfer.
fn choose(edges: &[Patch], from: &str, to: &str, full: u64) -> Vec<Patch> {
    let mut paths = HashMap::from([(from, (0u64, Vec::<&Patch>::new()))]);
    for _ in 0..HOPS {
        let previous = paths.clone();
        let mut improved = false;
        for edge in edges {
            let Some((cost, route)) = previous.get(edge.from.as_str()) else {
                continue;
            };
            let total = cost + edge.size;
            if total >= full
                || total > MAX_CHAIN
                || paths
                    .get(edge.to.as_str())
                    .is_some_and(|(best, _)| *best <= total)
            {
                continue;
            }
            let mut next = route.clone();
            next.push(edge);
            paths.insert(&edge.to, (total, next));
            improved = true;
        }
        if !improved {
            break;
        }
    }
    paths
        .get(to)
        .map(|(_, r)| r.iter().copied().cloned().collect())
        .unwrap_or_default()
}

impl Release {
    pub(super) fn valid_path(&self) -> bool {
        let Some(bundle) = &self.bundle else {
            return self.patches.is_empty();
        };
        if !bundle.valid() || self.patches.is_empty() || self.patches.len() > HOPS {
            return false;
        }
        let mut current = REVISION;
        let mut sum = 0;
        for link in &self.patches {
            if link.from != current
                || !link.valid()
                || link
                    .offset
                    .checked_add(link.size)
                    .is_none_or(|end| end > bundle.size)
            {
                return false;
            }
            current = &link.to;
            sum += link.size;
        }
        current == self.revision
            && sum < self.size
            && sum <= MAX_CHAIN
            && (bundle.prefixes.is_empty()
                || self
                    .patches
                    .last()
                    .is_some_and(|p| p.size >= SEGMENTS as u64))
    }
    pub(crate) fn download_size(&self) -> u64 {
        if self.patches.is_empty() {
            self.size
        } else {
            self.patches.iter().map(|p| p.size).sum()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rev(n: u8) -> String {
        format!("{n:040x}")
    }
    fn edge(a: u8, b: u8, size: u64) -> Patch {
        Patch {
            offset: 0,
            from: rev(a),
            to: rev(b),
            size,
            sha256: "b".repeat(64),
        }
    }
    #[test]
    fn cheapest_connected_path_wins_regardless_of_api_order() {
        let mut edges = vec![
            edge(2, 3, 20),
            edge(1, 3, 60),
            edge(4, 3, 1),
            edge(1, 2, 10),
            edge(3, 1, 1),
        ];
        let path = choose(&edges, &rev(1), &rev(3), 100);
        assert_eq!(path.iter().map(|p| p.size).collect::<Vec<_>>(), [10, 20]);
        assert!(choose(&edges, &rev(1), &rev(3), 30).is_empty());
        edges.push(edge(1, 3, 15));
        assert_eq!(choose(&edges, &rev(1), &rev(3), 100)[0].size, 15);
        let chain = (0..11).map(|i| edge(i, i + 1, 1)).collect::<Vec<_>>();
        assert_eq!(choose(&chain, &rev(0), &rev(10), 200).len(), 10);
        assert!(choose(&chain, &rev(0), &rev(11), 200).is_empty());
    }

    #[test]
    fn only_a_matching_checkpoint_table_accelerates_the_selected_final_hop() {
        let key = "1".repeat(64);
        let sha = "2".repeat(64);
        let prefix = "3".repeat(PREFIX_LEN);
        let files = [Asset {
            name: FILE.into(),
            size: 32,
            state: "uploaded".into(),
            digest: Some(format!("sha256:{key}")),
        }];
        let rows = serde_json::json!([
            ["native", rev(1), rev(2), 16, sha],
            ["native", rev(0), rev(1), 16, "a".repeat(64)]
        ]);
        let main = format!("<!-- newfm-bundle-v2 {key} {rows} -->");
        let extra = format!("<!-- newfm-prefixes-v1 {key} {{\"{sha}\":\"{prefix}\"}} -->");
        let read = |marker: &str| {
            let body = format!("{main}\r\n{marker}\r\n");
            let (bundle, path) = route(&files, &body, Format::Native, &rev(0), &rev(2), 100);
            assert_eq!(path.len(), 2);
            bundle.unwrap().prefixes
        };
        assert_eq!(read(&extra), prefix);
        for bad in [
            extra.replace(&key, &"9".repeat(64)),
            extra.replace(&sha, &"a".repeat(64)),
            extra.replace(&prefix, &"z".repeat(PREFIX_LEN)),
            extra.replace(&prefix, "short"),
            format!("{extra}\n{extra}"),
            String::new(),
        ] {
            assert!(read(&bad).is_empty());
        }
    }

    #[test]
    fn mixed_streams_keep_their_exact_ranges_and_reject_bad_directories() {
        let (sha, part) = ("f".repeat(64), "b".repeat(64));
        let rows = serde_json::json!([
            ["appimage", rev(0), rev(2), 40, part],
            ["native", rev(1), rev(2), 7, part],
            ["native", rev(0), rev(1), 10, part]
        ]);
        let body = format!(
            "Built from {}.\r\n<!-- newfm-bundle-v2 {sha} {rows} -->\r\n",
            rev(2)
        );
        let mut files = vec![Asset {
            name: FILE.into(),
            size: 57,
            state: "uploaded".into(),
            digest: Some(format!("sha256:{sha}")),
        }];
        let plan = |assets: &[Asset], data: &str, format| {
            route(assets, data, format, &rev(0), &rev(2), 100)
        };
        let (bundle, path) = plan(&files, &body, Format::Native);
        assert_eq!(bundle.unwrap().size, 57);
        assert_eq!(
            path.iter().map(|p| (p.offset, p.size)).collect::<Vec<_>>(),
            [(47, 10), (40, 7)]
        );
        assert_eq!(plan(&files, &body, Format::AppImage).1[0].size, 40);
        for bad in [
            body.replace(&sha, &"a".repeat(64)),
            body.replace(&part, "bad"),
            body.replace("appimage", "../file"),
            body.replace(&rev(1), "../other"),
            body.replace(",40,", ",0,"),
            body.replace(",40,", ",18446744073709551615,"),
            body.repeat(2),
        ] {
            assert_eq!(plan(&files, &bad, Format::Native), (None, vec![]));
        }
        files[0].size = 58;
        assert!(plan(&files, &body, Format::Native).1.is_empty());
        files[0].size = 57;
        files[0].digest = None;
        assert!(plan(&files, &body, Format::Native).1.is_empty());
    }
}
