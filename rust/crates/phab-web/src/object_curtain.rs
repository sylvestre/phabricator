//! What the curtain of an object's page adds after the controller's
//! actions, in the Phabricator style: the actions of
//! `PhabricatorSubscriptionsUIEventListener` (subscribe, mute) and
//! `PhabricatorFlagsUIEventListener` (flag), and the panels of the curtain
//! extensions, "Referenced Files" and "Subscribers"
//! (`PhabricatorSubscriptionsCurtainExtension`).
//!
//! The revision page draws its own (`crate::revision_view`), with tags.
//! [`user_ref()`] and [`ref_list()`] draw the users of other panels, like
//! a file's author.
//!
//! Left to PHP (`421`): objects with referenced files or flagged by the
//! viewer, subscribers other than users who can be reached, more than
//! eight subscribers (the "View All" link), and viewers who can't use the
//! Files, Flags or Subscriptions applications.

use std::collections::HashMap;

use phab_core::{Phid, PhidType};
use phab_db::edges;

use crate::diff_html::escape;
use crate::error::PageError;
use crate::hovercard::Handle;
use crate::phui::views::{Action, ObjectBox};
use crate::phui::{Attrs, Resources, TagView, div, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `$max_visible` of the subscribers panel.
const VISIBLE_SUBSCRIBERS: usize = 8;

/// A user a curtain panel shows (`PHUICurtainObjectRefView`): their
/// handle, profile image and account.
pub(crate) struct UserRef {
    pub(crate) handle: Handle,
    pub(crate) image: String,
    pub(crate) user: phab_auth::User,
}

/// The users' refs, in the order of `phids`: users Rust can't show, or
/// whose profile image PHP must cache, go to PHP.
pub(crate) async fn load_user_refs<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<Vec<UserRef>, PageError> {
    let database = state.database();
    let handles = crate::hovercard::load_handles(state, viewer, phids).await?;
    let users: HashMap<Phid, phab_auth::User> =
        phab_auth::user::load_users_by_phid(database, phids)
            .await?
            .into_iter()
            .map(|user| (user.phid.clone(), user))
            .collect();
    let mut refs = Vec::new();
    for phid in phids {
        let (Some(handle), Some(user)) = (handles.get(phid), users.get(phid)) else {
            return Err(PageError::Fallback("users Rust can't show in a curtain"));
        };
        let image = crate::profile_images::uri(database, state.config(), user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        refs.push(UserRef {
            handle: handle.clone(),
            image,
            user: user.clone(),
        });
    }
    Ok(refs)
}

/// `PhabricatorTypeaheadResult::getWireFormat()` of a user's token, as
/// `getWireTokens()` makes it from `newFromHandle()`: a disabled user's
/// has no color and the type `disabled`.
pub(crate) fn user_token(user: &phab_auth::User) -> serde_json::Value {
    let name = if user.real_name.is_empty() {
        user.user_name.clone()
    } else {
        format!("{} ({})", user.user_name, user.real_name)
    };
    let (color, kind) = if user.is_disabled {
        (None, "disabled")
    } else {
        (Some("blue"), "object")
    };
    serde_json::json!([
        null,
        null,
        user.phid.as_str(),
        null,
        name,
        null,
        null,
        null,
        "fa-user",
        null,
        null,
        color,
        kind
    ])
}

/// `PHUICurtainObjectRefView` of a user, highlighted for the viewer, with
/// the rendered date of `setEpoch()` under the name.
pub(crate) fn user_ref(
    resources: &mut Resources,
    user_ref: &UserRef,
    highlighted: bool,
    epoch: Option<&str>,
) -> String {
    let handle = &user_ref.handle;
    let class = if highlighted {
        "phui-curtain-object-ref-view phui-curtain-object-ref-view-highlighted"
    } else {
        "phui-curtain-object-ref-view"
    };
    TagView::default().render_lazy(
        resources,
        "div",
        Attrs::new().with("class", class),
        |resources| {
            resources.require("phui-curtain-object-ref-view-css");
            let more_rows = epoch.map(|epoch| {
                phutil_tag(
                    "tr",
                    &Attrs::new(),
                    Some(&phutil_tag(
                        "td",
                        &Attrs::new().with("class", "phui-curtain-object-ref-view-epoch-cell"),
                        Some(epoch),
                    )),
                )
            });
            let image = javelin_tag(
                resources,
                "a",
                Attrs::new()
                    .with(
                        "style",
                        format!("background-image: url({})", user_ref.image),
                    )
                    .with("href", &handle.uri)
                    .with("aural", false),
                None,
            );
            let title = crate::hovercard::handle_link(resources, handle, false);
            let (rowspan, row_class) = if more_rows.is_some() {
                (Some("2"), "phui-curtain-object-ref-view-with-content")
            } else {
                (None, "phui-curtain-object-ref-view-without-content")
            };
            let row = phutil_tag(
                "tr",
                &Attrs::new().with("class", row_class),
                Some(&format!(
                    "{}{}",
                    phutil_tag(
                        "td",
                        &Attrs::new()
                            .with("rowspan", rowspan)
                            .with("class", "phui-curtain-object-ref-view-image-cell"),
                        Some(&image),
                    ),
                    phutil_tag(
                        "td",
                        &Attrs::new().with("class", "phui-curtain-object-ref-view-title-cell"),
                        Some(&title),
                    ),
                )),
            );
            let body = format!("{row}{}", more_rows.unwrap_or_default());
            Some(phutil_tag(
                "table",
                &Attrs::new(),
                Some(&phutil_tag("tbody", &Attrs::new(), Some(&body))),
            ))
        },
    )
}

/// `PHUICurtainObjectRefListView` of rendered refs, "None" without any.
pub(crate) fn ref_list(resources: &mut Resources, refs: &str) -> String {
    resources.require("phui-curtain-object-ref-view-css");
    let refs = if refs.is_empty() {
        div("phui-curtain-object-ref-list-view-empty", "None")
    } else {
        refs.to_owned()
    };
    TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", "phui-curtain-object-ref-list-view"),
        Some(&refs),
    )
}

/// Leaves to PHP the objects with referenced files and those the viewer
/// flagged.
pub(crate) async fn refuse_files_and_flags<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<(), PageError> {
    let database = state.database();
    let exists = |table: &str, condition: &str| {
        format!(
            "SELECT 1 FROM {} WHERE {condition} LIMIT 1",
            database.table(
                if table == "file_attachment" {
                    "file"
                } else {
                    "flag"
                },
                table
            )
        )
    };
    let attached = phab_db::sqlx::query(&exists("file_attachment", "objectPHID = ?"))
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    if attached.is_some() {
        return Err(PageError::Fallback("referenced files"));
    }
    let flagged = phab_db::sqlx::query(&exists("flag", "ownerPHID = ? AND objectPHID = ?"))
        .bind(viewer.user.phid.as_str())
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    if flagged.is_some() {
        return Err(PageError::Fallback("flagged objects"));
    }
    Ok(())
}

/// The viewer's relation to an object, and its subscribers.
pub(crate) struct ObjectCurtain {
    phid: Phid,
    viewer: Phid,
    csrf: String,
    /// `isAutomaticallySubscribed()` of the viewer.
    auto_subscribed: bool,
    subscribed: bool,
    muted: bool,
    /// Sorted as the panel shows them.
    subscribers: Vec<UserRef>,
    /// The subscribers' PHIDs, as the edges list them.
    subscriber_phids: Vec<Phid>,
    /// A logged-out visitor: subscribing, muting and flagging are
    /// disabled (the listeners' `isLoggedIn()` and `!$user_phid`).
    logged_out: bool,
}

impl ObjectCurtain {
    /// Loads what the curtain shows of `phid` for the viewer, who is
    /// automatically subscribed to it when `auto_subscribed`.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        phid: &Phid,
        auto_subscribed: bool,
    ) -> Result<Self, PageError> {
        let usable = viewer
            .can_see_applications(
                state,
                &[
                    "PhabricatorFilesApplication",
                    "PhabricatorFlagsApplication",
                    "PhabricatorSubscriptionsApplication",
                ],
            )
            .await?;
        if usable.iter().any(|usable| !usable) {
            return Err(PageError::Fallback(
                "viewers who can't use files, flags or subscriptions",
            ));
        }
        refuse_files_and_flags(state, viewer, phid).await?;
        let database = state.database();
        let muted = !edges::load_destination_phids(
            database,
            std::slice::from_ref(phid),
            &[edges::MUTED_BY],
            Some(std::slice::from_ref(&viewer.user.phid)),
        )
        .await?
        .is_empty();
        let subscriber_phids = edges::load_destination_phids(
            database,
            std::slice::from_ref(phid),
            &[edges::OBJECT_HAS_SUBSCRIBER],
            None,
        )
        .await?;
        if subscriber_phids.len() > VISIBLE_SUBSCRIBERS {
            return Err(PageError::Fallback("objects with many subscribers"));
        }
        if subscriber_phids
            .iter()
            .any(|subscriber| subscriber.phid_type() != PhidType::USER)
        {
            return Err(PageError::Fallback("subscribers other than users"));
        }
        let subscribed = subscriber_phids.contains(&viewer.user.phid);
        let mut subscribers = load_user_refs(state, viewer, &subscriber_phids).await?;
        // `sortSubscriberPHIDs()` with handles: the viewer first, then
        // users by name.
        subscribers.sort_by_cached_key(|subscriber| {
            (
                subscriber.handle.phid != viewer.user.phid,
                subscriber.handle.name.to_lowercase(),
            )
        });
        Ok(Self {
            phid: phid.clone(),
            viewer: viewer.user.phid.clone(),
            csrf: viewer.csrf_token.clone(),
            auto_subscribed,
            subscribed,
            muted,
            subscribers,
            subscriber_phids,
            logged_out: viewer.is_anonymous(),
        })
    }

    /// The subscribers' accounts, as the edges list them.
    pub(crate) fn subscriber_users(&self) -> Vec<&phab_auth::User> {
        self.subscriber_phids
            .iter()
            .filter_map(|phid| {
                self.subscribers
                    .iter()
                    .find(|subscriber| subscriber.handle.phid == *phid)
                    .map(|subscriber| &subscriber.user)
            })
            .collect()
    }

    /// The subscription, mute and flag actions, after the controller's.
    pub(crate) fn actions(&self) -> Vec<Action> {
        let phid = self.phid.as_str();
        let subscription = if self.auto_subscribed {
            Action {
                icon: Some("fa-check-circle lightgreytext".to_owned()),
                workflow: true,
                disabled: true,
                form_csrf: Some(self.csrf.clone()),
                ..Action::link(
                    "Automatically Subscribed",
                    format!("/subscriptions/add/{phid}/"),
                )
            }
        } else if self.subscribed {
            Action {
                icon: Some("fa-minus-circle".to_owned()),
                workflow: true,
                form_csrf: Some(self.csrf.clone()),
                ..Action::link("Unsubscribe", format!("/subscriptions/delete/{phid}/"))
            }
        } else {
            Action {
                icon: Some("fa-plus-circle".to_owned()),
                workflow: true,
                disabled: self.logged_out,
                form_csrf: Some(self.csrf.clone()),
                ..Action::link("Subscribe", format!("/subscriptions/add/{phid}/"))
            }
        };
        let mute = if self.muted {
            Action {
                icon: Some("fa-volume-off".to_owned()),
                workflow: true,
                color: Some("action-item-red"),
                ..Action::link(
                    "Unmute Notifications",
                    format!("/subscriptions/mute/{phid}/"),
                )
            }
        } else {
            Action {
                icon: Some("fa-volume-up".to_owned()),
                workflow: true,
                disabled: self.logged_out,
                ..Action::link("Mute Notifications", format!("/subscriptions/mute/{phid}/"))
            }
        };
        let flag = Action {
            icon: Some("fa-flag".to_owned()),
            workflow: true,
            disabled: self.logged_out,
            ..Action::link("Flag For Later", format!("/flag/edit/{phid}/"))
        };
        vec![subscription, mute, flag]
    }

    /// `PHUICurtainView`: the action list with its ID, then the
    /// controller's panels (header text and HTML body), then the
    /// extensions'.
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        action_list_id: &str,
        actions: &[Action],
        panels: Vec<(String, String)>,
    ) -> String {
        match self.render_with(resources, action_list_id, actions, |_| {
            Ok::<_, std::convert::Infallible>(panels)
        }) {
            Ok(html) => html,
            Err(never) => match never {},
        }
    }

    /// [`Self::render()`] with the controller's panels rendered once the
    /// action list is, as PHP renders them (their metadata follows the
    /// actions').
    pub(crate) fn render_with<E>(
        &self,
        resources: &mut Resources,
        action_list_id: &str,
        actions: &[Action],
        panels: impl FnOnce(&mut Resources) -> Result<Vec<(String, String)>, E>,
    ) -> Result<String, E> {
        resources.require("phui-curtain-view-css");
        let list =
            crate::phui::views::action_list_with_id(resources, actions, Some(action_list_id));
        let mut panels = panels(resources)?;
        panels.extend(self.panels(resources));
        let mut panels_html = String::new();
        for (header, body) in panels {
            let content = format!(
                "{}{}",
                div("phui-curtain-panel-header", &escape(&header)),
                div("phui-curtain-panel-body", &body)
            );
            panels_html.push_str(&TagView::default().render(
                resources,
                "div",
                Attrs::new().with("class", "phui-curtain-panel"),
                Some(&content),
            ));
        }
        let mut curtain_box = ObjectBox::new();
        curtain_box
            .classes
            .push("phui-two-column-properties".to_owned());
        curtain_box.children = Box::new(move |_| format!("{list}{panels_html}"));
        let rendered = curtain_box.render(resources);
        Ok(TagView::default().render(resources, "div", Attrs::new(), Some(&rendered)))
    }

    /// The "Referenced Files" and "Subscribers" panels.
    fn panels(&self, resources: &mut Resources) -> Vec<(String, String)> {
        let files = ref_list(resources, "");
        let mut refs = String::new();
        for subscriber in &self.subscribers {
            refs.push_str(&user_ref(
                resources,
                subscriber,
                subscriber.handle.phid == self.viewer,
                None,
            ));
        }
        let subscribers = ref_list(resources, &refs);
        vec![
            ("Referenced Files".to_owned(), files),
            ("Subscribers".to_owned(), subscribers),
        ]
    }
}
