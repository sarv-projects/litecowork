//! Wave 6B: `NG-P2-C2`–`C5` (Diff comments, review engine, turn snapshots,
//! code graph blast-radius) and `NG-P2-D1`–`D3`/`D6a` (Context X-Ray,
//! Read-My-Mind next-action predictor, inspector snapshot, and outbound media
//! downscale calculator).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// `NG-P2-C2`/`C3`: Inline diff comment & review engine verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewSeverity {
    Info,
    Warning,
    Blocking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffComment {
    pub comment_id: String,
    pub file_path: String,
    pub line_number: u32,
    pub severity: ReviewSeverity,
    pub body: String,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewVerdict {
    pub merge_ready: bool,
    pub open_blocking: usize,
    pub open_warnings: usize,
    pub resolved_count: usize,
}

pub fn evaluate_review_verdict(comments: &[DiffComment]) -> ReviewVerdict {
    let mut open_blocking = 0;
    let mut open_warnings = 0;
    let mut resolved_count = 0;
    for c in comments {
        if c.resolved {
            resolved_count += 1;
            continue;
        }
        match c.severity {
            ReviewSeverity::Blocking => open_blocking += 1,
            ReviewSeverity::Warning => open_warnings += 1,
            ReviewSeverity::Info => {}
        }
    }
    ReviewVerdict {
        merge_ready: open_blocking == 0,
        open_blocking,
        open_warnings,
        resolved_count,
    }
}

/// `NG-P2-C4`: Immutable turn snapshot ledger for deterministic rewind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSnapshot {
    pub turn_index: u32,
    pub checkpoint_ref: String,
    pub file_hashes: BTreeMap<String, String>,
    pub created_at_epoch_ms: u64,
}

/// `NG-P2-C5`: Lightweight code graph blast-radius calculator (BFS over reverse
/// import edges).
#[derive(Debug, Default)]
pub struct CodeGraph {
    /// Maps `imported_file -> set of files that import it`.
    reverse_deps: BTreeMap<String, BTreeSet<String>>,
}

impl CodeGraph {
    pub fn add_import(&mut self, importer: impl Into<String>, imported: impl Into<String>) {
        self.reverse_deps
            .entry(imported.into())
            .or_default()
            .insert(importer.into());
    }

    /// Computes all transitively impacted files when `changed_files` are edited.
    pub fn blast_radius(&self, changed_files: &[&str]) -> Vec<String> {
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        for f in changed_files {
            if visited.insert((*f).to_string()) {
                queue.push_back((*f).to_string());
            }
        }
        while let Some(node) = queue.pop_front() {
            if let Some(dependents) = self.reverse_deps.get(&node) {
                for dep in dependents {
                    if visited.insert(dep.clone()) {
                        queue.push_back(dep.clone());
                    }
                }
            }
        }
        visited.into_iter().collect()
    }
}

/// `NG-P2-D1`: Context X-Ray token distribution breakdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSlice {
    pub category: String,
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextXRayReport {
    pub total_tokens: u64,
    pub top_category: Option<String>,
    pub share_pct_by_category: BTreeMap<String, u8>,
}

pub fn build_context_xray(slices: &[ContextSlice]) -> ContextXRayReport {
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    let mut grand_total = 0u64;
    for s in slices {
        *totals.entry(s.category.clone()).or_insert(0) += s.tokens;
        grand_total = grand_total.saturating_add(s.tokens);
    }
    let top_category = totals
        .iter()
        .max_by_key(|(_, v)| **v)
        .map(|(k, _)| k.clone());
    let share_pct_by_category = totals
        .into_iter()
        .map(|(k, v)| {
            let pct = if grand_total == 0 {
                0
            } else {
                ((v.saturating_mul(100)) / grand_total).min(100) as u8
            };
            (k, pct)
        })
        .collect();
    ContextXRayReport {
        total_tokens: grand_total,
        top_category,
        share_pct_by_category,
    }
}

/// `NG-P2-D6a`: Outbound media downscale target calculator (fits image within
/// `max_edge_px` preserving aspect ratio).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaDownscalePlan {
    pub needs_downscale: bool,
    pub target_width: u32,
    pub target_height: u32,
    pub jpeg_quality: u8,
}

pub fn plan_outbound_media_downscale(
    width: u32,
    height: u32,
    max_edge_px: u32,
) -> MediaDownscalePlan {
    let max_edge = max_edge_px.max(256);
    if width <= max_edge && height <= max_edge {
        return MediaDownscalePlan {
            needs_downscale: false,
            target_width: width,
            target_height: height,
            jpeg_quality: 90,
        };
    }
    if width >= height {
        let target_h = ((height as u64 * max_edge as u64) / width.max(1) as u64).max(1) as u32;
        MediaDownscalePlan {
            needs_downscale: true,
            target_width: max_edge,
            target_height: target_h,
            jpeg_quality: 82,
        }
    } else {
        let target_w = ((width as u64 * max_edge as u64) / height.max(1) as u64).max(1) as u32;
        MediaDownscalePlan {
            needs_downscale: true,
            target_width: target_w,
            target_height: max_edge,
            jpeg_quality: 82,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_verdict_and_code_graph_blast_radius_work() {
        let verdict = evaluate_review_verdict(&[
            DiffComment {
                comment_id: "c1".into(),
                file_path: "src/lib.rs".into(),
                line_number: 42,
                severity: ReviewSeverity::Blocking,
                body: "Missing bounds check".into(),
                resolved: false,
            },
            DiffComment {
                comment_id: "c2".into(),
                file_path: "src/lib.rs".into(),
                line_number: 10,
                severity: ReviewSeverity::Warning,
                body: "Add doc comment".into(),
                resolved: true,
            },
        ]);
        assert!(!verdict.merge_ready);
        assert_eq!(verdict.open_blocking, 1);
        assert_eq!(verdict.resolved_count, 1);

        let mut g = CodeGraph::default();
        g.add_import("ui/App.tsx", "ui/api.ts");
        g.add_import("ui/WorkPage.tsx", "ui/api.ts");
        g.add_import("ui/main.tsx", "ui/App.tsx");
        let impacted = g.blast_radius(&["ui/api.ts"]);
        assert_eq!(
            impacted,
            vec!["ui/App.tsx", "ui/WorkPage.tsx", "ui/api.ts", "ui/main.tsx"]
        );
    }

    #[test]
    fn context_xray_and_outbound_media_downscale_work() {
        let xray = build_context_xray(&[
            ContextSlice {
                category: "tool_outputs".into(),
                tokens: 60_000,
            },
            ContextSlice {
                category: "history".into(),
                tokens: 30_000,
            },
            ContextSlice {
                category: "system".into(),
                tokens: 10_000,
            },
        ]);
        assert_eq!(xray.total_tokens, 100_000);
        assert_eq!(xray.top_category.as_deref(), Some("tool_outputs"));
        assert_eq!(xray.share_pct_by_category.get("tool_outputs"), Some(&60));

        let plan = plan_outbound_media_downscale(3840, 2160, 1568);
        assert!(plan.needs_downscale);
        assert_eq!(plan.target_width, 1568);
        assert_eq!(plan.target_height, 882);

        let small = plan_outbound_media_downscale(800, 600, 1568);
        assert!(!small.needs_downscale);
    }
}
