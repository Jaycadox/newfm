//! Only accept links between full Git revisions on this release channel.
//! File names are reconstructed here. The graph never supplies a URL.
use super::*;
use std::collections::HashMap;

const HOPS: usize = 10;
const MAX_PATCH: u64 = 48 << 20;
const MAX_CHAIN: u64 = 96 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Patch {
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
    pub fn name(&self, format: Format) -> String {
        format!(
            "NewFM-update-v1-{}-{}-{}.zst",
            format.slug(),
            self.from,
            self.to
        )
    }
    fn parse(asset: &Asset, format: Format) -> Option<Self> {
        let suffix = asset
            .name
            .strip_prefix("NewFM-update-v1-")?
            .strip_prefix(format.slug())?
            .strip_prefix('-')?
            .strip_suffix(".zst")?;
        let (from, to) = suffix.split_once('-')?;
        let patch = Self {
            from: from.to_owned(),
            to: to.to_owned(),
            size: asset.size,
            sha256: asset
                .digest
                .as_deref()?
                .strip_prefix("sha256:")?
                .to_ascii_lowercase(),
        };
        (asset.state == "uploaded" && patch.valid()).then_some(patch)
    }
}

// Positive costs and at most ten transitions. Prefer fewer requests for
// equally small paths, and prefer a full download to a longer transfer.
pub(super) fn choose(
    assets: &[Asset],
    format: Format,
    from: &str,
    to: &str,
    full: u64,
) -> Vec<Patch> {
    if !hex(from, 40) || from == to || assets.len() > 256 {
        return vec![];
    }
    let edges = assets
        .iter()
        .filter_map(|a| Patch::parse(a, format))
        .collect::<Vec<_>>();
    let mut paths = HashMap::from([(from, (0u64, Vec::<&Patch>::new()))]);
    for _ in 0..HOPS {
        let previous = paths.clone();
        let mut improved = false;
        for edge in &edges {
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
        if self.patches.is_empty() {
            return true;
        }
        if self.patches.len() > HOPS {
            return false;
        }
        let mut current = REVISION;
        let mut sum = 0;
        for link in &self.patches {
            if link.from != current || !link.valid() {
                return false;
            }
            current = &link.to;
            sum += link.size;
        }
        current == self.revision && sum < self.size && sum <= MAX_CHAIN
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
    fn edge(a: u8, b: u8, size: u64) -> Asset {
        Asset {
            name: format!("NewFM-update-v1-native-{}-{}.zst", rev(a), rev(b)),
            size,
            state: "uploaded".into(),
            digest: Some(format!("sha256:{}", "b".repeat(64))),
        }
    }
    #[test]
    fn cheapest_connected_path_wins_regardless_of_api_order() {
        let mut assets = vec![
            edge(2, 3, 20),
            edge(1, 3, 60),
            edge(4, 3, 1),
            edge(1, 2, 10),
            edge(3, 1, 1),
        ];
        let route = |items: &[Asset], size| choose(items, Format::Native, &rev(1), &rev(3), size);
        let path = route(&assets, 100);
        assert_eq!(path.iter().map(|p| p.size).collect::<Vec<_>>(), [10, 20]);
        assert!(route(&assets, 30).is_empty());
        assert!(choose(&assets, Format::AppImage, &rev(1), &rev(3), 500).is_empty());
        assets.push(edge(1, 3, 15));
        assert_eq!(route(&assets, 100)[0].size, 15);
    }
    #[test]
    fn ignore_unknown_formats_broken_routes_and_unverified_files() {
        let mut assets = (0..11).map(|i| edge(i, i + 1, 1)).collect::<Vec<_>>();
        let route = |items: &[Asset], to| choose(items, Format::Native, &rev(0), &rev(to), 200);
        assert_eq!(route(&assets, 10).len(), 10);
        assert!(route(&assets, 11).is_empty());
        assets[0].digest = None;
        assert!(route(&assets, 10).is_empty());
        for name in ["../foo", "native-other", "appimage", "native/../../out"] {
            assets[0] = edge(0, 1, 1);
            assets[0].name = assets[0].name.replace("native", name);
            assert!(route(&assets, 10).is_empty());
        }
        assets[0] = edge(0, 1, u64::MAX);
        assert!(route(&assets, 10).is_empty());
    }
}
