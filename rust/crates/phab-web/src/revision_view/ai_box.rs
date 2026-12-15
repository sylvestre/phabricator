//! Mozilla's AI change box (`DifferentialAIChangeView`, Bug 2091563) in
//! PHP's markup: the last of `DifferentialRevisionWarning`'s warnings, a
//! `PHUIInfoView` with the `ai-change` class whose stylesheet is
//! moz-extensions' (`ai-change-css`). Its children render when the view
//! does, before the box itself: who approved the change
//! (`renderHandle()`, a plain link), the confidence's tag, the details
//! (`PHUIRemarkupView`) and the AI summary under "Show details". The
//! comparison button (`baseDiffID`) goes to PHP.

use std::fmt::Write as _;

use phab_app_differential::ai_change::{self, AiChange};
use phab_app_differential::storage::Revision;
use phab_core::Phid;

use super::Handles;
use crate::ai_change::{Severity, confidence_color, diff_id, heading, text};
use crate::celerity::MOZ_EXTENSIONS;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::views::Tag;
use crate::phui::{Resources, TagView, div, layout};
use crate::state::WebState;
use crate::viewer::WebUser;

/// A paragraph of the box's body.
enum Paragraph {
    /// Text, as HTML.
    Text(&'static str),
    /// `renderApproval()`: the approver and the diff they approved.
    Approval(Phid, String),
}

/// What the box shows, loaded before the page renders.
pub(super) struct AiBox {
    severity: Severity,
    title: String,
    paragraphs: Vec<Paragraph>,
    confidence: Option<String>,
    /// "About this revision": the details' remarkup, with its metadata
    /// marks.
    details: Option<String>,
    summary: Option<String>,
}

impl AiBox {
    /// The approver, whose handle the page loads.
    pub(super) fn handles(&self) -> impl Iterator<Item = &Phid> {
        self.paragraphs
            .iter()
            .filter_map(|paragraph| match paragraph {
                Paragraph::Approval(phid, _) => Some(phid),
                Paragraph::Text(_) => None,
            })
    }
}

/// `DifferentialAIChangeView::render()`'s parts for `viewer`: `None`
/// without an AI change.
pub(super) async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    change: &AiChange,
) -> Result<Option<AiBox>, PageError> {
    let Some((severity, title, _)) = heading(change, revision) else {
        return Ok(None);
    };
    if diff_id(change, ai_change::KEY_BASE_DIFF_ID)?.is_some_and(|id| id != 0) {
        return Err(PageError::Fallback("AI changes with a comparison button"));
    }
    // `renderApproval()`: `null` without an approver.
    let approval = match change
        .get(ai_change::KEY_APPROVER_PHID)
        .filter(|value| phab_core::php::is_truthy(value))
    {
        None => None,
        Some(approver) => {
            let approver = approver
                .as_str()
                .filter(|phid| phid.starts_with("PHID-USER-"))
                .ok_or(PageError::Fallback(
                    "an AI change approver who isn't a user",
                ))?;
            let diff = diff_id(change, ai_change::KEY_CHANGE_DIFF_ID)?
                .map(|id| id.to_string())
                .unwrap_or_default();
            Some(Paragraph::Approval(Phid::new(approver), diff))
        }
    };
    let mut paragraphs = Vec::new();
    if revision.is_closed() {
        paragraphs.push(approval.unwrap_or(Paragraph::Text(
            "This revision was closed before anyone approved the AI change.",
        )));
    } else {
        match severity {
            Severity::Notice => {
                paragraphs.push(Paragraph::Text(
                    "This revision was updated after the AI change, so normal review covers it.",
                ));
                paragraphs.extend(approval);
            }
            Severity::Success => paragraphs.extend(approval),
            Severity::Warning => paragraphs.push(Paragraph::Text(
                if crate::ai_change::can_approve(change, revision, &viewer.user) {
                    "Check the change, then use &quot;Approve AI Change&quot; in the actions \
                     below. Lando won&#039;t land this revision until someone approves it."
                } else {
                    "Lando won&#039;t land this revision until someone approves the AI change."
                },
            )),
        }
    }
    let details = match text(change, ai_change::KEY_DETAILS)? {
        Some(details) => Some(
            crate::remarkup::render_phui_views(state, &viewer.user.viewer(), &[details.as_str()])
                .await?
                .remove(0),
        ),
        None => None,
    };
    Ok(Some(AiBox {
        severity,
        title,
        paragraphs,
        confidence: text(change, ai_change::KEY_CONFIDENCE)?,
        details,
        summary: text(change, ai_change::KEY_SUMMARY)?,
    }))
}

/// `renderSection()`.
fn section(title: &str, content: &str) -> String {
    div(
        "ai-change-section",
        &format!("{}{content}", div("ai-change-section-title", title)),
    )
}

/// The box, as the main column renders it.
pub(super) fn render(
    resources: &mut Resources,
    handles: &Handles,
    ai_box: &AiBox,
) -> Result<String, PageError> {
    resources.require_from(MOZ_EXTENSIONS, "ai-change-css");
    let mut body = String::new();
    for paragraph in &ai_box.paragraphs {
        let html = match paragraph {
            Paragraph::Text(text) => (*text).to_owned(),
            Paragraph::Approval(approver, diff) => format!(
                "{} approved the change in diff {}.",
                handles.plain(resources, approver)?,
                escape(diff)
            ),
        };
        let _ = write!(body, "<p>{html}</p>");
    }
    // `renderConfidenceLine()`.
    if let Some(confidence) = &ai_box.confidence {
        let tag = Tag {
            name: format!("Confidence: {confidence}"),
            color: Some(confidence_color(confidence).to_owned()),
            view: TagView {
                classes: vec!["ai-change-confidence".to_owned()],
                ..TagView::default()
            },
            ..Tag::default()
        }
        .render(resources);
        let _ = write!(body, "<p class=\"ai-change-confidence-line\">{tag}</p>");
    }
    // `renderMore()`: the details, then the summary.
    let mut sections = String::new();
    if let Some(details) = &ai_box.details {
        let mut details = details.clone();
        crate::remarkup::number_marks(resources, &mut details);
        sections.push_str(&section(
            "About this revision",
            &div("ai-change-details", &div("phabricator-remarkup", &details)),
        ));
    }
    if let Some(summary) = &ai_box.summary {
        sections.push_str(&section(
            "AI summary",
            &format!("<p class=\"ai-change-summary\">{}</p>", escape(summary)),
        ));
    }
    if !sections.is_empty() {
        let _ = write!(
            body,
            "<details class=\"ai-change-more\"><summary>Show details</summary>{sections}</details>"
        );
    }
    Ok(layout::info_view_icon_view(
        resources,
        (ai_box.severity.key(), false),
        Some(&ai_box.title),
        Some(&body),
        &TagView {
            classes: vec!["ai-change".to_owned()],
            ..TagView::default()
        },
    ))
}
