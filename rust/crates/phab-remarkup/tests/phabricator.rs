//! The Phabricator rules, with objects resolved by hand.

use std::fmt::Write as _;
use std::sync::Arc;

use phab_remarkup::objects::{HandleTag, Preview};
use phab_remarkup::{
    Config, FileObject, Highlighter, Markup, MentionedUser, Mode, ObjectHandle, RepositoryRef,
    Resolved, phabricator,
};

fn config() -> Config {
    Config {
        allowed_protocols: ["http", "https"].map(str::to_owned).into(),
        base_uri: Some("https://phabricator.test/".to_owned()),
        bugzilla_url: Some("https://bugzilla.test".to_owned()),
        self_hosts: ["phabricator.test".to_owned()].into(),
        ..phabricator::default_config()
    }
}

fn resolved() -> Resolved {
    let mut resolved = Resolved::default();
    resolved.objects.insert(
        ("D", b"12".to_vec()),
        ObjectHandle {
            phid: "PHID-DREV-12".to_owned(),
            name: b"D12".to_vec(),
            full_name: b"D12: Fix <it>".to_vec(),
            uri: b"/D12".to_vec(),
            closed: true,
            ..ObjectHandle::default()
        },
    );
    resolved.objects.insert(
        ("#", b"Firefox-Build".to_vec()),
        ObjectHandle {
            phid: "PHID-PROJ-1".to_owned(),
            name: b"Firefox Build".to_vec(),
            full_name: b"Firefox Build".to_vec(),
            uri: b"/tag/firefox-build/".to_vec(),
            closed: false,
            ..ObjectHandle::default()
        },
    );
    add_other_objects(&mut resolved);
    resolved.users.insert(
        b"alice".to_vec(),
        MentionedUser {
            phid: "PHID-USER-alice".to_owned(),
            user_name: b"Alice".to_vec(),
            is_disabled: false,
            is_unresponsive: false,
            can_view_context: false,
            tag_icon: None,
        },
    );
    resolved
}

/// The objects of the rules beyond Differential, projects and people.
fn add_other_objects(resolved: &mut Resolved) {
    resolved.objects.insert(
        ("H", b"3".to_vec()),
        ObjectHandle {
            phid: "PHID-HRUL-3".to_owned(),
            name: b"H3".to_vec(),
            full_name: b"H3 Security".to_vec(),
            uri: b"/H3".to_vec(),
            ..ObjectHandle::default()
        },
    );
    resolved.objects.insert(
        ("", b"rMOZILLACENTRALabcdef1".to_vec()),
        ObjectHandle {
            phid: "PHID-CMIT-1".to_owned(),
            name: b"rMOZILLACENTRALabcdef123456".to_vec(),
            full_name: b"rMOZILLACENTRALabcdef123456: Land it".to_vec(),
            uri: b"/rMOZILLACENTRALabcdef123456".to_vec(),
            ..ObjectHandle::default()
        },
    );
    resolved.objects.insert(
        ("F", b"7".to_vec()),
        ObjectHandle {
            phid: "PHID-FILE-7".to_owned(),
            name: b"F7".to_vec(),
            full_name: b"F7: shot.png".to_vec(),
            uri: b"/F7".to_vec(),
            ..ObjectHandle::default()
        },
    );
    resolved.files.insert(
        b"7".to_vec(),
        FileObject {
            name: b"shot.png".to_vec(),
            mime_type: b"image/png".to_vec(),
            best_uri: b"/file/data/key/PHID-FILE-7/shot.png".to_vec(),
            download_uri: b"/file/download/key/PHID-FILE-7/shot.png".to_vec(),
            preview: Some(Preview {
                uri: b"/file/xform/preview/PHID-FILE-7/key/".to_vec(),
                size: Some((b"220".to_vec(), b"110".to_vec())),
            }),
            image_size: Some((800, 400)),
            is_viewable_image: true,
            byte_size: 2048,
            alt_text: b"Screenshot".to_vec(),
            ..FileObject::default()
        },
    );
    resolved.handles.insert(
        "PHID-DREV-12".to_owned(),
        resolved.objects[&("D", b"12".to_vec())].clone(),
    );
    resolved.repositories.insert(
        b"mozilla-central".to_vec(),
        RepositoryRef {
            phid: "PHID-REPO-1".to_owned(),
            monogram: b"rMOZILLACENTRAL".to_vec(),
            uri: b"/source/mozilla-central/".to_vec(),
            default_branch: Some(b"default".to_vec()),
            searchfox: Some(b"https://searchfox.org/mozilla-central/".to_vec()),
        },
    );
    resolved.repositories.insert(
        b"try".to_vec(),
        RepositoryRef {
            phid: "PHID-REPO-2".to_owned(),
            monogram: b"R2".to_vec(),
            uri: b"/source/try/".to_vec(),
            default_branch: Some(b"default".to_vec()),
            searchfox: None,
        },
    );
}

fn render(text: &str, mode: Mode) -> (String, Vec<String>) {
    let engine = phabricator::engine(config());
    let prepared = engine.prepare(text.as_bytes(), mode);
    let rendered = engine.finish(prepared, resolved());
    (
        String::from_utf8(rendered.output.into_bytes()).unwrap(),
        rendered.metadata.mentioned_phids,
    )
}

fn html(text: &str) -> String {
    render(text, Mode::Html).0
}

#[test]
fn references_to_visible_objects_link() {
    assert_eq!(
        html("See D12."),
        "<p>See <a href=\"/D12\" class=\"remarkup-object remarkup-object-closed\" \
         title=\"D12: Fix &lt;it&gt;\" data-phid=\"PHID-DREV-12\">D12</a>.</p>"
    );
    assert_eq!(
        html("D12#inline-3"),
        "<p><a href=\"/D12#inline-3\" class=\"remarkup-object remarkup-object-closed\" \
         title=\"D12: Fix &lt;it&gt;\" data-phid=\"PHID-DREV-12\">D12#inline-3</a></p>"
    );
    assert_eq!(
        html("{D12}"),
        "<p><a href=\"/D12\" class=\"remarkup-object remarkup-object-closed\" \
         title=\"D12: Fix &lt;it&gt;\" data-phid=\"PHID-DREV-12\">D12: Fix &lt;it&gt;</a></p>"
    );
}

#[test]
fn hidden_or_missing_objects_stay_text() {
    assert_eq!(html("D13 and {D14}"), "<p>D13 and {D14}</p>");
    // Not references: inside words, code and links.
    assert_eq!(html("xD12 D12x `D12`").matches("data-phid").count(), 0);
}

#[test]
fn text_mode_gives_production_uris() {
    let (text, phids) = render("D12 and @alice", Mode::Text);
    assert_eq!(text, "D12 <https://phabricator.test/D12> and @alice\n");
    assert_eq!(phids, ["PHID-DREV-12"]);
}

#[test]
fn mentions_link_to_profiles() {
    let (output, phids) = render("@ALICE, @bob and x@alice", Mode::Html);
    assert_eq!(
        output,
        "<p><a href=\"/p/Alice/\" class=\"remarkup-mention remarkup-mention-exiled\" \
         data-phid=\"PHID-USER-alice\">@Alice</a>, \
         <span class=\"phabricator-remarkup-mention-unknown\">@bob</span> and x@alice</p>"
    );
    assert_eq!(phids, ["PHID-USER-alice"]);
}

#[test]
fn projects_show_their_name() {
    assert_eq!(
        html("#Firefox-Build, #unknown"),
        "<p><a href=\"/tag/firefox-build/\" class=\"remarkup-project\" \
         data-phid=\"PHID-PROJ-1\">Firefox Build</a>, #unknown</p>"
    );
}

#[test]
fn bugs_link_to_bugzilla() {
    assert_eq!(
        html("Bug 1234 comment 5, bug #99"),
        "<p><a href=\"https://bugzilla.test/show_bug.cgi?id=1234#c5\">Bug 1234 comment 5</a>, \
         <a href=\"https://bugzilla.test/show_bug.cgi?id=99\">bug #99</a></p>"
    );
}

#[test]
fn line_breaks_are_kept() {
    assert_eq!(html("a\nb"), "<p>a<br />\nb</p>");
}

#[test]
fn review_helper_frontmatter() {
    let text = "---\nreviewhelper:\n  severity: major\n  category: security\n---\n\nThe **text**.";
    // PHP's rendering, without the Javelin metadata of the icon.
    assert_eq!(
        html(text),
        "<p class=\"reviewhelper-severity-label\" style=\"display: none;\" \
         data-reviewhelper-frontmatter=\"{&quot;severity&quot;:&quot;major&quot;,&quot;category&quot;:&quot;security&quot;}\">\
         <span class=\"reviewhelper-severity-part\">Major</span> <span class=\"reviewhelper-category-part\">\
         <span class=\"visual-only phui-icon-view phui-font-fa fa-lock\" aria-hidden=\"true\"></span> Security</span></p>\n\n\
         <p>The <strong>text</strong>.</p>"
    );
    assert_eq!(
        render(text, Mode::Text).0,
        "[Major] [Security]\n\nThe **text**.\n"
    );
    // A broken frontmatter disappears, like in PHP.
    assert_eq!(
        html("---\nreviewhelper:\n  severity: huge\n---\nx"),
        "\n\n<p>x</p>"
    );
}

/// Phabricator's rule renders each step as a shade `PHUITagView` as it
/// marks the text up (PHP's markup cache holds this, with the icon's
/// metadata ID).
#[test]
fn phui_navigation_sequences_render_tags_at_once() {
    let engine = phabricator::engine(phab_remarkup::Config {
        phui_tags: true,
        ..config()
    });
    let markup = |text: &str| {
        String::from_utf8(
            engine
                .markup(text.as_bytes(), Mode::Html)
                .output
                .into_bytes(),
        )
        .unwrap()
    };
    assert_eq!(
        markup("{nav,  icon=info-circle, name=nitpick:} x"),
        "<p><span class=\"remarkup-nav-sequence\">\x02earlytag\x02<span class=\"phui-tag-view \
         phui-tag-type-shade phui-tag-grey phui-tag-shade phui-tag-icon-view \"><span \
         class=\"phui-tag-core \"><span class=\"visual-only phui-icon-view phui-font-fa \
         fa-info-circle\" data-meta=\"\x02early\x02\" aria-hidden=\"true\"></span>nitpick:\
         </span></span></span> x</p>"
    );
    assert_eq!(
        markup("{nav A > type=instructions, name=B, href=https://x.test/, icon=nope}"),
        "<p><span class=\"remarkup-nav-sequence\">\x02earlytag\x02<span class=\"phui-tag-view \
         phui-tag-type-shade phui-tag-grey phui-tag-shade \"><span class=\"phui-tag-core \">A\
         </span></span><span class=\"remarkup-nav-sequence-arrow\"> \u{2192} </span>\
         \x02earlytag\x02<a href=\"https://x.test/\" class=\"phui-tag-view phui-tag-type-shade \
         phui-tag-indigo phui-tag-shade \" target=\"_blank\" rel=\"noreferrer\"><span \
         class=\"phui-tag-core \"><em>B</em></span></a></span></p>"
    );
}

#[test]
fn phui_views_carry_metadata_marks() {
    let engine = phabricator::engine(phab_remarkup::Config {
        phui_tags: true,
        ..config()
    });
    let text = "---\nreviewhelper:\n  severity: nit\n  category: style\n---\nUse {icon thumbs-up}.";
    let output = engine.markup(text.as_bytes(), Mode::Html).output;
    let output = String::from_utf8(output.into_bytes()).unwrap();
    // The block's icon renders as PHP marks it up, the stored icon when
    // PHP restores it.
    assert!(
        output.contains("fa-paint-brush\" data-meta=\"\x02early\x02\""),
        "{output}"
    );
    assert!(
        output.contains("<span class=\"visual-only phui-icon-view phui-font-fa fa-thumbs-up\" data-meta=\"\x021:icon\x02\" aria-hidden=\"true\"></span>"),
        "{output}"
    );
}

#[test]
fn markup_is_safe_html() {
    let engine = phabricator::engine(config());
    let output = engine.markup(b"<script>", Mode::Html).output;
    assert_eq!(output, Markup::html("<p>&lt;script&gt;</p>"));
}

fn text(text: &str) -> String {
    render(text, Mode::Text).0
}

#[test]
fn eval_names_the_platform() {
    assert_eq!(
        html("${{{strings.platform.server.name}}} ${{{x.y}}}"),
        "<p>Phabricator ${{{x.y}}}</p>"
    );
}

#[test]
fn keys_show_their_symbols() {
    assert_eq!(
        html("{key cmd shift P}"),
        "<p><kbd title=\"Command\">\u{2318}</kbd><span class=\"kbd-join\">+</span>\
         <kbd title=\"Shift\">\u{21e7}</kbd><span class=\"kbd-join\">+</span><kbd>P</kbd></p>"
    );
    assert_eq!(text("{key ctrl \\}}"), "[\u{2303}] + [}]\n");
}

#[test]
fn navigation_sequences() {
    assert_eq!(
        html("{nav icon=home, name=Home > Settings > type=instructions, name=Pick one}"),
        "<p><span class=\"remarkup-nav-sequence\"><span class=\"remarkup-nav-item\">\
         <span class=\"fa fa-home remarkup-icon\" aria-hidden=\"true\"></span>Home</span>\
         <span class=\"remarkup-nav-sequence-arrow\"> \u{2192} </span>\
         <span class=\"remarkup-nav-item\">Settings</span>\
         <span class=\"remarkup-nav-sequence-arrow\"> \u{2192} </span>\
         <span class=\"remarkup-nav-item remarkup-nav-instructions\"><em>Pick one</em></span></span></p>"
    );
    assert_eq!(text("{nav A > B}"), "A > B\n");
    // Only remote links are linked.
    assert!(html("{nav name=X, href=https://x.test/}").contains("href=\"https://x.test/\""));
    assert!(!html("{nav name=X, href=javascript:alert(1)}").contains("href"));
}

#[test]
fn icons_are_checked() {
    assert_eq!(
        html("{icon camera, color=red, spin} {icon nope color=nocolor} {icon bug color=red spin}"),
        "<p><span class=\"fa fa-camera remarkup-icon remarkup-icon-red fa-spin\" aria-hidden=\"true\"></span> \
         <span class=\"fa fa-paw remarkup-icon\" aria-hidden=\"true\"></span> \
         <span class=\"fa fa-bug remarkup-icon\" aria-hidden=\"true\"></span></p>"
    );
    assert_eq!(text("{icon camera}"), "{icon camera}\n");
}

#[test]
fn emoji() {
    assert_eq!(
        html("ok :+1: :thumbsup: :nope:"),
        "<p>ok \u{1f44d} \u{1f44d} :nope:</p>"
    );
}

#[test]
fn config_options_link_to_their_page() {
    assert_eq!(
        html("@{config:bugzilla.url} @{config:no.such.key}"),
        "<p><a href=\"/config/edit/bugzilla.url/\" target=\"_blank\">bugzilla.url</a> \
         @{config:no.such.key}</p>"
    );
    assert_eq!(text("@{config:bugzilla.url}"), "\"bugzilla.url\"\n");
}

#[test]
fn youtube_only_when_enabled() {
    let link = "https://www.youtube.com/watch?v=abc";
    assert!(!html(link).contains("iframe"));
    let engine = phabricator::engine(Config {
        youtube: true,
        ..config()
    });
    let output = engine
        .markup(link.as_bytes(), Mode::Html)
        .output
        .into_bytes();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "<p><div class=\"embedded-youtube-video\"><iframe width=\"650\" height=\"400\" \
         style=\"margin: 1em auto; border: 0px;\" src=\"https://www.youtube.com/embed/abc\" \
         frameborder=\"0\"></iframe></div></p>"
    );
}

#[test]
fn external_images_go_through_the_proxy() {
    assert_eq!(
        html("{img https://x.test/a b.png} {img src=https://x.test/c.png, width=20} {img nope}"),
        "<p><img src=\"/file/imageproxy/?uri=https%3A%2F%2Fx.test%2Fa+b.png\" \
         class=\"remarkup-external-image\" /> \
         <img src=\"/file/imageproxy/?uri=https%3A%2F%2Fx.test%2Fc.png\" width=\"20\" \
         class=\"remarkup-external-image\" /> {img nope}</p>"
    );
}

#[test]
fn handles_show_visible_objects() {
    assert_eq!(
        html("{PHID-DREV-12} {PHID-DREV-99} {PHID-ZZZZ-1}"),
        "<p><a href=\"/D12\" class=\"remarkup-handle remarkup-handle-closed\" \
         data-phid=\"PHID-DREV-12\">D12: Fix &lt;it&gt;</a> {PHID-DREV-99} {PHID-ZZZZ-1}</p>"
    );
    assert_eq!(text("{PHID-DREV-12}"), "{PHID-DREV-12}\n");
}

#[test]
fn other_monograms() {
    let output = html("H3, rMOZILLACENTRALabcdef1 and H4");
    assert!(output.contains(">H3</a>"), "{output}");
    assert!(
        output.contains("href=\"/rMOZILLACENTRALabcdef123456\""),
        "{output}"
    );
    assert!(output.ends_with(" and H4</p>"), "{output}");
}

#[test]
fn files_embed() {
    assert_eq!(
        html("{F7}"),
        "<p><div class=\"phabricator-remarkup-embed-layout-left\">\
         <a href=\"/file/data/key/PHID-FILE-7/shot.png\" class=\"phabricator-remarkup-embed-image\" \
         target=\"_blank\"><img src=\"/file/xform/preview/PHID-FILE-7/key/\" width=\"220\" \
         height=\"110\" alt=\"Screenshot\" /></a></div></p>"
    );
    let full = html("{F7, size=full, alt=\"A shot\", layout=right, float}");
    assert!(
        full.contains("height=\"400\" width=\"800\" alt=\"A shot\""),
        "{full}"
    );
    assert!(
        full.contains(
            "phabricator-remarkup-embed-layout-right phabricator-remarkup-embed-float-right"
        ),
        "{full}"
    );
    let link = html("{F7, layout=link}");
    assert!(link.contains("class=\"remarkup-file-link\""), "{link}");
    assert!(link.contains("F7 \u{b7} 2 KB"), "{link}");
    assert_eq!(text("{F7}"), "F7: shot.png <https://phabricator.test/F7>\n");
}

#[test]
fn source_links() {
    assert_eq!(
        html("{src mozilla-central:dom/a.cpp, line=12}"),
        "<p><a href=\"https://searchfox.org/mozilla-central/source/dom/a.cpp#12\" \
         class=\"remarkup-source-link\" data-phid=\"PHID-REPO-1\">\
         <span class=\"fa fa-file-text-o remarkup-icon\" aria-hidden=\"true\"></span>\
         rMOZILLACENTRAL dom/a.cpp:12</a></p>"
    );
    let output = html("{src b.py repository=try, commit=abc, ref=beta}");
    assert!(
        output.contains("href=\"/source/try/browse/beta/b.py;abc\""),
        "{output}"
    );
    assert!(output.contains("R2 b.py (on beta at abc)"), "{output}");
    assert!(html("{src a.cpp}").contains("remarkup-syntax-hint"));
    assert_eq!(html("{src secret:a.cpp}"), "<p>{src secret:a.cpp}</p>");
}

#[test]
fn links_to_the_install() {
    assert_eq!(
        html("https://phabricator.test/D12 and {https://phabricator.test/D12}"),
        "<p><a href=\"https://phabricator.test/D12\" class=\"remarkup-handle remarkup-handle-closed\" \
         data-phid=\"PHID-DREV-12\">https://phabricator.test/D12</a> and \
         <a href=\"https://phabricator.test/D12\" class=\"remarkup-handle remarkup-handle-closed\" \
         data-phid=\"PHID-DREV-12\">D12: Fix &lt;it&gt;</a></p>"
    );
    let output = html("https://phabricator.test/source/mozilla-central/browse/default/a.cpp$3");
    assert!(
        output.contains("class=\"remarkup-source-link\""),
        "{output}"
    );
    // Elsewhere, or hidden: plain links.
    assert!(html("https://other.test/D12").contains("class=\"remarkup-link\""));
    assert!(html("https://phabricator.test/D99").contains("class=\"remarkup-link\""));
}

#[test]
fn references_to_resolve() {
    let engine = phabricator::engine(config());
    let prepared = engine.prepare(
        b"D1 {F2} https://phabricator.test/H5 https://phabricator.test/@Bob {PHID-USER-x} \
          {src mozilla-central:a} https://phabricator.test/diffusion/R2/browse/x",
        Mode::Html,
    );
    assert_eq!(
        prepared.object_references(),
        [
            ("D", b"1".to_vec()),
            ("F", b"2".to_vec()),
            ("H", b"5".to_vec())
        ]
    );
    assert_eq!(prepared.mentioned_usernames(), [b"bob".to_vec()]);
    assert_eq!(prepared.handle_phids(), ["PHID-USER-x"]);
    assert_eq!(
        prepared.repository_identifiers(),
        [b"mozilla-central".to_vec(), b"R2".to_vec()]
    );
}

#[test]
fn code_blocks_use_the_highlighter() {
    let engine = phabricator::engine(Config {
        highlighter: Some(Highlighter(Arc::new(|language: &[u8], code: &[u8]| {
            Some(Markup::html([language, b":", code].concat()))
        }))),
        ..config()
    });
    let output = engine.markup(b"```lang=rust\nfn x\n```", Mode::Html).output;
    assert!(
        String::from_utf8_lossy(output.as_bytes())
            .contains("<pre class=\"remarkup-code\">rust:fn x</pre>"),
        "{output:?}"
    );
    // Console sessions go to the highlighter too (Pygments, since Bug
    // 2093445).
    let console = engine.markup(b"```\n$ ls\n```", Mode::Html).output;
    assert!(
        String::from_utf8_lossy(console.as_bytes())
            .contains("<pre class=\"remarkup-code\">console:$ ls</pre>"),
        "{console:?}"
    );
}

/// PHP's `PHUITagView` mentions number their hovercards as `restore()`
/// renders them: in the order the tags were stored, inner quotes first.
#[test]
fn phui_tag_mentions_number_their_hovercards_in_storage_order() {
    let engine = phabricator::engine(Config {
        phui_tags: true,
        ..config()
    });
    let mut resolved = Resolved::default();
    for (name, phid, is_disabled, is_unresponsive) in [
        ("alice", "PHID-USER-alice", false, false),
        ("bob", "PHID-USER-bob", true, true),
        ("carol", "PHID-USER-carol", false, true),
    ] {
        resolved.users.insert(
            name.as_bytes().to_vec(),
            MentionedUser {
                phid: phid.to_owned(),
                user_name: name.as_bytes().to_vec(),
                is_disabled,
                is_unresponsive,
                can_view_context: true,
                tag_icon: None,
            },
        );
    }
    let text =
        ">>! In D1#1, @alice wrote:\n> >>! In D1#2, @bob wrote:\n> > Inner.\n>\n> Outer @alice.";
    let prepared = engine.prepare(text.as_bytes(), Mode::Html);
    let output = engine.finish(prepared, resolved.clone()).output;
    let output = String::from_utf8(output.into_bytes()).unwrap();
    assert!(
        output.contains(
            "<a href=\"/p/bob/\" class=\"phui-tag-view phui-tag-type-person \" \
             data-sigil=\"hovercard\" data-meta=\"\x021:PHID-USER-bob\x02\">\
             <span class=\"phui-tag-core phui-tag-color-person\">\
             <span class=\"phui-tag-dot phui-tag-color-grey\"></span>@bob</span></a>"
        ),
        "{output:?}"
    );
    let marks: Vec<&str> = output.split('\x02').skip(1).step_by(2).collect();
    assert_eq!(
        marks,
        ["3:PHID-USER-alice", "1:PHID-USER-bob", "2:PHID-USER-alice"],
        "{output:?}"
    );
    // A user who can't be reached (`!isResponsive()`) has a violet dot.
    let prepared = engine.prepare(b"Ask @carol.", Mode::Html);
    let output = engine.finish(prepared, resolved).output;
    let output = String::from_utf8(output.into_bytes()).unwrap();
    assert!(
        output.contains(
            "<span class=\"phui-tag-core phui-tag-color-person\">\
             <span class=\"phui-tag-dot phui-tag-color-violet\"></span>@carol</span></a>"
        ),
        "{output:?}"
    );
}

/// With `phui_tags`, references to revisions are PHP's `PHUITagView`s
/// (`renderHovertag()`), struck out when closed, whose hovercards number
/// in the order `didMarkupText()` renders them, apart from `restore()`'s.
#[test]
fn phui_tags_render_revision_references_as_object_tags() {
    let engine = phabricator::engine(Config {
        phui_tags: true,
        ..config()
    });
    let prepared = engine.prepare(b"See {D12} and D12#3, @alice.", Mode::Html);
    let output = engine.finish(prepared, resolved()).output;
    let output = String::from_utf8(output.into_bytes()).unwrap();
    assert_eq!(
        output,
        "<p>See <a href=\"/D12\" class=\"phui-tag-view phui-tag-type-object \" \
         data-sigil=\"hovercard\" data-meta=\"\x02object1:PHID-DREV-12\x02\"><span \
         class=\"phui-tag-core-closed\"><span class=\"phui-tag-core phui-tag-color-object\">\
         D12: Fix &lt;it&gt;</span></span></a> and <a href=\"/D12#3\" class=\"phui-tag-view \
         phui-tag-type-object \" data-sigil=\"hovercard\" \
         data-meta=\"\x02object2:PHID-DREV-12\x02\"><span class=\"phui-tag-core-closed\"><span \
         class=\"phui-tag-core phui-tag-color-object\">D12#3</span></span></a>, <a \
         href=\"/p/Alice/\" class=\"phui-tag-view phui-tag-type-person phui-tag-icon-view \
         phui-tag-exiled \" data-sigil=\"hovercard\" data-meta=\"\x022:^PHID-USER-alice\x02\">\
         <span class=\"phui-tag-core phui-tag-color-person\"><span class=\"visual-only \
         phui-icon-view phui-font-fa fa-eye-slash red\" data-meta=\"\x021:icon\x02\" \
         aria-hidden=\"true\"></span>@Alice</span></a>.</p>",
        "alice can't see the context object: exiled, the icon's metadata first"
    );
}

/// With `phui_tags`, project tags and links to revisions are their
/// handles' tags (`renderTag()`), rendered by `restore()`: the icon's
/// metadata first, then the hovercard's (a late `~` mark, without the
/// context object). Handles without a tag keep the Rust interface's look,
/// which the pages leave to PHP.
#[test]
fn phui_tags_render_handle_tags() {
    let engine = phabricator::engine(Config {
        phui_tags: true,
        ..config()
    });
    let mut resolved = resolved();
    for handle in resolved.objects.values_mut() {
        handle.tag = Some(HandleTag {
            icon: b"fa-users".to_vec(),
            color: b"violet".to_vec(),
        });
    }
    let prepared = engine.prepare(
        b"#Firefox-Build {icon bug spin} https://phabricator.test/D12",
        Mode::Html,
    );
    let output = engine.finish(prepared, resolved).output;
    let output = String::from_utf8(output.into_bytes()).unwrap();
    assert_eq!(
        output,
        "<p><a href=\"/tag/firefox-build/\" class=\"phui-tag-view phui-tag-type-shade \
         phui-tag-violet phui-tag-shade phui-tag-icon-view \" data-sigil=\"hovercard\" \
         data-meta=\"\x025:~PHID-PROJ-1\x02\"><span class=\"phui-tag-core \"><span \
         class=\"visual-only phui-icon-view phui-font-fa fa-users\" data-meta=\"\x024:icon\x02\" \
         aria-hidden=\"true\"></span>Firefox Build</span></a> <span class=\"visual-only \
         phui-icon-view phui-font-fa fa-bug  ph-spin\" data-meta=\"\x021:icon\x02\" \
         aria-hidden=\"true\"></span> <a href=\"https://phabricator.test/D12\" \
         class=\"phui-tag-view phui-tag-type-shade phui-tag-violet phui-tag-shade \
         phui-tag-icon-view \" data-sigil=\"hovercard\" data-meta=\"\x023:~PHID-DREV-12\x02\">\
         <span class=\"phui-tag-core \"><span class=\"visual-only phui-icon-view phui-font-fa \
         fa-users\" data-meta=\"\x022:icon\x02\" aria-hidden=\"true\"></span>\
         https://phabricator.test/D12</span></a></p>"
    );
}

/// As PHP's pages render them, image embeds are `lightboxable` links
/// (`renderImageFile()`), their metadata the next object mark: the
/// caller numbers it, then decodes the hex-encoded values.
#[test]
fn phui_tags_render_lightboxable_images() {
    let engine = phabricator::engine(Config {
        phui_tags: true,
        ..config()
    });
    let prepared = engine.prepare(b"{F7}", Mode::Html);
    let output = engine.finish(prepared, resolved()).output;
    let output = String::from_utf8(output.into_bytes()).unwrap();
    let hex = |value: &str| -> String {
        value.bytes().fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
    };
    let meta = format!(
        "\x02object1:lightbox:{}.{}.{}.{}.{}\x02",
        hex("PHID-FILE-7"),
        hex("/file/data/key/PHID-FILE-7/shot.png"),
        hex("/file/download/key/PHID-FILE-7/shot.png"),
        hex("Screenshot"),
        hex("F7"),
    );
    assert!(
        output.contains(&format!(
            "class=\"phabricator-remarkup-embed-image\" data-sigil=\"lightboxable\" \
             data-meta=\"{meta}\"><img src=\"/file/xform/preview/PHID-FILE-7/key/\""
        )),
        "{output}"
    );
    assert!(!output.contains("target=\"_blank\""), "{output}");
}
