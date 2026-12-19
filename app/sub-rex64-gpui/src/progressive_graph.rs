//! Pure-Rust port of Nanolize's `progressive-graph.js` + `semantic-zoom.js`.
//!
//! Renders one hierarchy level at a time (paged `1..=100` items), supports
//! semantic zoom drill-in (`>= 1.55x`) / drill-out (`<= 0.64x`), and NEVER
//! mutates the user's `selected_ids` set during navigation.
//!
//! Zero `unsafe`, zero GPUI dependencies — fully unit-testable in isolation.

use std::collections::{BTreeMap, BTreeSet};

pub const ENTER_RATIO: f32 = 1.55;
pub const EXIT_RATIO: f32 = 0.64;
#[allow(dead_code)]
pub const TRANSITION_MS: u64 = 360;
pub const DEFAULT_PAGE_SIZE: usize = 24;
pub const MAX_PAGE_SIZE: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphItem {
    pub id: String,
    pub parent: Option<String>,
    pub label: String,
    pub addr: Option<String>,
    pub is_leaf: bool,
}

#[derive(Debug, Clone)]
pub struct GraphIndex {
    items: Vec<GraphItem>,
    by_id: BTreeMap<String, usize>,
    children: BTreeMap<Option<String>, Vec<usize>>,
    roots: Vec<usize>,
    depths: Vec<usize>,
}

impl Default for GraphIndex {
    fn default() -> Self {
        Self::from_items(&[])
    }
}

impl GraphIndex {
    /// Builds an indexed containment tree iteratively (safe for 150k+ nodes and deep chains).
    pub fn from_items(raw: &[GraphItem]) -> Self {
        let mut items = Vec::with_capacity(raw.len());
        let mut by_id = BTreeMap::new();
        for item in raw {
            if item.id.is_empty() || by_id.contains_key(&item.id) {
                continue;
            }
            let idx = items.len();
            by_id.insert(item.id.clone(), idx);
            items.push(item.clone());
        }

        let mut children: BTreeMap<Option<String>, Vec<usize>> = BTreeMap::new();
        let mut roots = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            let valid_parent = item
                .parent
                .as_ref()
                .filter(|p| *p != &item.id && by_id.contains_key(*p))
                .cloned();
            if valid_parent.is_none() {
                roots.push(idx);
            }
            children.entry(valid_parent).or_default().push(idx);
        }

        // Compute depths iteratively (guards against any cycle).
        let mut depths = vec![usize::MAX; items.len()];
        for i in 0..items.len() {
            if depths[i] != usize::MAX {
                continue;
            }
            let mut chain = Vec::new();
            let mut seen = BTreeSet::new();
            let mut cur = Some(i);
            let mut base_depth = 0usize;
            while let Some(ci) = cur {
                if depths[ci] != usize::MAX {
                    base_depth = depths[ci] + 1;
                    break;
                }
                if !seen.insert(ci) {
                    base_depth = 0;
                    break;
                }
                chain.push(ci);
                cur = items[ci]
                    .parent
                    .as_deref()
                    .filter(|p| *p != items[ci].id)
                    .and_then(|p| by_id.get(p).copied());
            }
            for (step, ci) in chain.into_iter().rev().enumerate() {
                depths[ci] = base_depth + step;
            }
        }

        Self {
            items,
            by_id,
            children,
            roots,
            depths,
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&GraphItem> {
        self.by_id.get(id).map(|&i| &self.items[i])
    }

    pub fn has_children(&self, id: &str) -> bool {
        self.children
            .get(&Some(id.to_string()))
            .is_some_and(|c| !c.is_empty())
    }

    #[allow(dead_code)]
    pub fn depth_of(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).map(|&i| self.depths[i])
    }

    pub fn parent_of(&self, id: &str) -> Option<&str> {
        self.get(id)
            .and_then(|n| n.parent.as_deref())
            .filter(|p| *p != id && self.by_id.contains_key(*p))
    }

    pub fn ancestors(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cur = self.parent_of(id);
        while let Some(pid) = cur {
            if !seen.insert(pid) {
                break;
            }
            out.push(pid.to_string());
            cur = self.parent_of(pid);
        }
        out.reverse();
        out
    }

    pub fn direct_child_count(&self, id: &str) -> usize {
        self.children
            .get(&Some(id.to_string()))
            .map_or(0, Vec::len)
    }

    /// Returns one paged presentation frame (matching `NanolizeProgressiveGraph.frame`).
    pub fn frame(&self, req: &FrameRequest) -> GraphFrame {
        let page_size = req.page_size.clamp(1, MAX_PAGE_SIZE);
        let query = req.search.trim().to_ascii_lowercase();
        let searching = !query.is_empty();

        let focus_id = req
            .focus_id
            .as_deref()
            .filter(|id| self.by_id.contains_key(*id))
            .map(str::to_string);

        let single_root = if self.roots.len() == 1 {
            Some(self.items[self.roots[0]].id.clone())
        } else {
            None
        };

        let context_id = if searching {
            None
        } else if let Some(ref f) = focus_id {
            Some(f.clone())
        } else if let Some(ref r) = single_root
            && self.has_children(r)
        {
            Some(r.clone())
        } else {
            None
        };

        let mut candidates: Vec<usize> = if searching {
            self.items
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    n.label.to_ascii_lowercase().contains(&query)
                        || n.id.to_ascii_lowercase().contains(&query)
                        || n.addr
                            .as_deref()
                            .is_some_and(|a| a.to_ascii_lowercase().contains(&query))
                })
                .map(|(i, _)| i)
                .collect()
        } else {
            self.children
                .get(&context_id)
                .cloned()
                .unwrap_or_default()
        };

        let total = candidates.len();
        let pages = total.div_ceil(page_size).max(1);
        let page = req.page.min(pages - 1);
        let start_idx = page * page_size;
        let end_idx = (start_idx + page_size).min(total);
        candidates = if start_idx < total {
            candidates[start_idx..end_idx].to_vec()
        } else {
            Vec::new()
        };

        let level_ids: Vec<String> = candidates
            .iter()
            .map(|&i| self.items[i].id.clone())
            .collect();
        let mut ids = Vec::with_capacity(level_ids.len() + usize::from(context_id.is_some()));
        if let Some(ref cid) = context_id {
            ids.push(cid.clone());
        }
        ids.extend(level_ids.iter().cloned());

        let breadcrumbs = match focus_id {
            Some(ref fid) => {
                let mut bc = self.ancestors(fid);
                bc.push(fid.clone());
                bc
            }
            None => Vec::new(),
        };

        GraphFrame {
            context_id,
            ids,
            level_ids,
            breadcrumbs,
            page,
            pages,
            total,
            start: if total == 0 { 0 } else { start_idx + 1 },
            end: end_idx,
            searching,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FrameRequest {
    pub focus_id: Option<String>,
    pub page: usize,
    pub page_size: usize,
    pub search: String,
}

impl Default for FrameRequest {
    fn default() -> Self {
        Self {
            focus_id: None,
            page: 0,
            page_size: DEFAULT_PAGE_SIZE,
            search: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphFrame {
    pub context_id: Option<String>,
    pub ids: Vec<String>,
    pub level_ids: Vec<String>,
    pub breadcrumbs: Vec<String>,
    pub page: usize,
    pub pages: usize,
    pub total: usize,
    pub start: usize,
    pub end: usize,
    pub searching: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthIntent {
    In,
    Out,
}

/// Port of `NanolizeSemanticZoom.depthIntent`: returns `In` at >= 1.55x, `Out` at <= 0.64x.
pub fn depth_intent(
    zoom: f32,
    base_zoom: f32,
    direction: f32,
    can_enter: bool,
    can_exit: bool,
) -> Option<DepthIntent> {
    if !zoom.is_finite() || !base_zoom.is_finite() || base_zoom <= 0.0 {
        return None;
    }
    let ratio = zoom / base_zoom;
    if direction > 0.0 && can_enter && ratio >= ENTER_RATIO {
        return Some(DepthIntent::In);
    }
    if direction < 0.0 && can_exit && ratio <= EXIT_RATIO {
        return Some(DepthIntent::Out);
    }
    None
}

/// Port of `NanolizeSemanticZoom.interpolateCamera` zoom curve (cubic ease-out in log space).
#[allow(dead_code)]
pub fn interpolate_zoom(from: f32, to: f32, progress: f32) -> f32 {
    let t = progress.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - t).powi(3);
    (from.max(0.001).ln() + (to.max(0.001).ln() - from.max(0.001).ln()) * ease).exp()
}

/// Navigation state kept strictly separate from `selected_ids` so zooming/drilling
/// never modifies the user's selected scope.
#[derive(Debug, Clone, Default)]
pub struct NavigationState {
    pub focus_id: Option<String>,
    pub page: usize,
    pub page_size: usize,
}

impl NavigationState {
    pub fn new(page_size: usize) -> Self {
        Self {
            focus_id: None,
            page: 0,
            page_size: page_size.clamp(1, MAX_PAGE_SIZE),
        }
    }

    pub fn drill_into(&mut self, index: &GraphIndex, id: &str) -> bool {
        if index.has_children(id) {
            self.focus_id = Some(id.to_string());
            self.page = 0;
            true
        } else {
            false
        }
    }

    pub fn drill_out(&mut self, index: &GraphIndex) -> bool {
        let Some(cur) = self.focus_id.clone() else {
            return false;
        };
        self.focus_id = index.parent_of(&cur).map(str::to_string);
        self.page = 0;
        true
    }
}

/// Builds `GraphItem`s for a multi-binary run: one root hub plus one top-level
/// group/hub per binary (each containing its own leaf targets).
#[allow(dead_code)]
pub fn multi_binary_items(
    root_label: &str,
    binaries: &[(String, Vec<(String, Option<String>)>)],
) -> Vec<GraphItem> {
    let mut items = Vec::new();
    items.push(GraphItem {
        id: "root".into(),
        parent: None,
        label: root_label.to_string(),
        addr: None,
        is_leaf: false,
    });
    for (b_idx, (bin_name, targets)) in binaries.iter().enumerate() {
        let bin_id = format!("bin_{b_idx}_{}", sanitize_id(bin_name));
        items.push(GraphItem {
            id: bin_id.clone(),
            parent: Some("root".into()),
            label: bin_name.clone(),
            addr: None,
            is_leaf: false,
        });
        for (t_idx, (t_label, t_addr)) in targets.iter().enumerate() {
            items.push(GraphItem {
                id: format!("{bin_id}_t_{t_idx}"),
                parent: Some(bin_id.clone()),
                label: t_label.clone(),
                addr: t_addr.clone(),
                is_leaf: true,
            });
        }
    }
    items
}

fn sanitize_id(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_large_tree(groups: usize, leaves_per_group: usize) -> Vec<GraphItem> {
        let mut items = Vec::with_capacity(1 + groups + groups * leaves_per_group);
        items.push(GraphItem {
            id: "root".into(),
            parent: None,
            label: "Game.exe".into(),
            addr: None,
            is_leaf: false,
        });
        for g in 0..groups {
            let gid = format!("reg_{g:04}");
            items.push(GraphItem {
                id: gid.clone(),
                parent: Some("root".into()),
                label: format!("Region {g}"),
                addr: None,
                is_leaf: false,
            });
            for l in 0..leaves_per_group {
                items.push(GraphItem {
                    id: format!("fn_{g:04}_{l:04}"),
                    parent: Some(gid.clone()),
                    label: format!("sub_{g:02}{l:04}"),
                    addr: Some(format!("0x14{:02x}{l:04x}", g % 255)),
                    is_leaf: true,
                });
            }
        }
        items
    }

    #[test]
    fn pages_150k_nodes_fast_and_accurately() {
        // 150 regions * 1,000 leaves = 150,000 leaves (+ 151 hubs = 150,151 nodes)
        let raw = make_large_tree(150, 1000);
        assert_eq!(raw.len(), 150_151);

        let idx = GraphIndex::from_items(&raw);
        assert_eq!(idx.len(), 150_151);

        // Top level shows ONLY the 150 region hubs, paged at 12 per page (never 150k!).
        let top = idx.frame(&FrameRequest {
            focus_id: None,
            page: 0,
            page_size: 12,
            search: String::new(),
        });
        assert_eq!(top.context_id.as_deref(), Some("root"));
        assert_eq!(top.total, 150);
        assert_eq!(top.pages, 13);
        assert_eq!(top.start, 1);
        assert_eq!(top.end, 12);
        assert_eq!(top.level_ids.len(), 12);
        assert_eq!(top.ids.len(), 13); // root + 12 children

        // Drilling into one region pages its 1,000 leaves cleanly (max 100 per page).
        let region_page = idx.frame(&FrameRequest {
            focus_id: Some("reg_0007".into()),
            page: 9,
            page_size: 100,
            search: String::new(),
        });
        assert_eq!(region_page.total, 1000);
        assert_eq!(region_page.pages, 10);
        assert_eq!(region_page.start, 901);
        assert_eq!(region_page.end, 1000);
        assert_eq!(region_page.level_ids.len(), 100);
        assert_eq!(region_page.breadcrumbs, vec!["root", "reg_0007"]);

        // Out-of-bounds page clamps cleanly and page_size clamps to 100.
        let clamped = idx.frame(&FrameRequest {
            focus_id: Some("reg_0007".into()),
            page: 999,
            page_size: 5000,
            search: String::new(),
        });
        assert_eq!(clamped.page, 9);
        assert_eq!(clamped.level_ids.len(), 100);
    }

    #[test]
    fn semantic_zoom_respects_155_and_064_thresholds() {
        assert_eq!(depth_intent(1.54, 1.0, 1.0, true, true), None);
        assert_eq!(depth_intent(1.55, 1.0, 1.0, true, true), Some(DepthIntent::In));
        assert_eq!(depth_intent(1.80, 1.0, 1.0, false, true), None);
        assert_eq!(depth_intent(1.80, 1.0, -1.0, true, true), None);

        assert_eq!(depth_intent(0.65, 1.0, -1.0, true, true), None);
        assert_eq!(depth_intent(0.64, 1.0, -1.0, true, true), Some(DepthIntent::Out));
        assert_eq!(depth_intent(0.40, 1.0, -1.0, true, false), None);
        assert_eq!(depth_intent(0.40, 1.0, 1.0, true, true), None);

        // Log-space interpolation bounds
        assert!((interpolate_zoom(1.0, 2.0, 0.0) - 1.0).abs() < 1e-4);
        assert!((interpolate_zoom(1.0, 2.0, 1.0) - 2.0).abs() < 1e-4);
        let mid = interpolate_zoom(1.0, 2.0, 0.5);
        assert!(mid > 1.0 && mid < 2.0);
    }

    #[test]
    fn navigation_never_mutates_selected_ids() {
        let idx = GraphIndex::from_items(&make_large_tree(3, 5));
        let mut selected: BTreeSet<String> = ["fn_0000_0001", "fn_0002_0004"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let expected = selected.clone();

        let mut nav = NavigationState::new(12);
        assert!(nav.drill_into(&idx, "reg_0001"));
        assert_eq!(nav.focus_id.as_deref(), Some("reg_0001"));
        let _ = idx.frame(&FrameRequest {
            focus_id: nav.focus_id.clone(),
            page: nav.page,
            page_size: nav.page_size,
            search: "0003".into(),
        });
        assert!(nav.drill_out(&idx));
        assert_eq!(nav.focus_id.as_deref(), Some("root"));
        assert_eq!(selected, expected);

        // Selecting stays completely independent of navigation state
        selected.insert("fn_0001_0000".into());
        assert_eq!(selected.len(), 3);
    }

    #[test]
    fn groups_multiple_binaries_as_top_level_hubs() {
        let items = multi_binary_items(
            "MyApp",
            &[
                (
                    "NativeEngine.dll".into(),
                    vec![
                        ("init_renderer".into(), Some("0x14001000".into())),
                        ("step_physics".into(), Some("0x14002000".into())),
                    ],
                ),
                (
                    "GameUI.exe".into(),
                    vec![("MainWindow.cs".into(), None)],
                ),
            ],
        );
        let idx = GraphIndex::from_items(&items);
        let top = idx.frame(&FrameRequest::default());
        assert_eq!(top.context_id.as_deref(), Some("root"));
        assert_eq!(top.total, 2);
        assert_eq!(top.level_ids.len(), 2);

        let native_id = &top.level_ids[0];
        let native_frame = idx.frame(&FrameRequest {
            focus_id: Some(native_id.clone()),
            ..FrameRequest::default()
        });
        assert_eq!(native_frame.total, 2);
        assert_eq!(native_frame.breadcrumbs, vec!["root", native_id]);

        let dotnet_id = &top.level_ids[1];
        let dotnet_frame = idx.frame(&FrameRequest {
            focus_id: Some(dotnet_id.clone()),
            ..FrameRequest::default()
        });
        assert_eq!(dotnet_frame.total, 1);
    }
}
