//! A video's details, read from YouTube's own answer where rustypipe cannot.
//!
//! rustypipe refuses the whole page over one block it does not know. A video
//! several channels made together has a different owner block, and one not yet
//! public to everyone has no view count, so neither ever showed a description
//! or comments, however often it was asked for. This reads the same answer
//! leniently, into rustypipe's own type, so everything after it stays one path.
use anyhow::{Context, Result};
use rustypipe::model::{
    VideoDetails as RustyVideoDetails, VideoPlayer as RustyVideoPlayer,
    richtext::{Style, TextComponent},
};
use serde_json::{Value, json};

/// Call `visit` with every value under `key`, however deep, until it answers.
fn find_map<'a, T>(
    value: &'a Value,
    key: &str,
    visit: &mut impl FnMut(&'a Value) -> Option<T>,
) -> Option<T> {
    match value {
        Value::Object(fields) => {
            if let Some(found) = fields.get(key).and_then(&mut *visit) {
                return Some(found);
            }
            fields
                .values()
                .find_map(|field| find_map(field, key, visit))
        }
        Value::Array(items) => items.iter().find_map(|item| find_map(item, key, visit)),
        _ => None,
    }
}

/// A text as YouTube writes it: `simpleText`, `runs`, or `content`.
fn text(value: &Value) -> Option<String> {
    let whole = value.get("simpleText").or_else(|| value.get("content"));
    if let Some(whole) = whole.and_then(Value::as_str) {
        return Some(whole.to_string());
    }
    let runs = value.get("runs")?.as_array()?;
    Some(
        runs.iter()
            .filter_map(|run| run.get("text")?.as_str())
            .collect(),
    )
}

/// The digits of a full count: "70,142" out of a sentence.
fn digits(text: &str) -> Option<u64> {
    text.chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

fn thumbnails(sources: Option<&Value>) -> Vec<Value> {
    sources
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|source| {
            Some(json!({
                "url": source.get("url")?.as_str()?,
                // An avatar in a stack comes without its size.
                "width": source.get("width").and_then(Value::as_u64).unwrap_or(88),
                "height": source.get("height").and_then(Value::as_u64).unwrap_or(88),
            }))
        })
        .collect()
}

/// The channel a video belongs to. Of several that made it together, the
/// first is the one that uploaded it.
fn owner(owner: &Value, player: Option<&RustyVideoPlayer>) -> Option<Value> {
    let single = owner
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)
        .map(|id| {
            (
                id.to_string(),
                owner.get("title").and_then(text),
                thumbnails(owner.pointer("/thumbnail/thumbnails")),
            )
        });
    let (id, name, avatar) = single.or_else(|| {
        let first = find_map(owner, "listItemViewModel", &mut |item| {
            let id = find_map(item, "browseEndpoint", &mut |endpoint| {
                endpoint.get("browseId")?.as_str().map(str::to_string)
            })?;
            Some((id, item.get("title").and_then(text)))
        });
        let (id, name) = first?;
        let avatar = find_map(owner, "avatarViewModel", &mut |avatar| {
            avatar.pointer("/image/sources")
        });
        Some((id, name, thumbnails(avatar)))
    })?;
    let uploader = player.map(|player| &player.details);
    Some(json!({
        "id": id,
        "name": name
            .or_else(|| uploader.and_then(|details| details.channel_name.clone()))
            .unwrap_or_default(),
        "avatar": avatar,
        "verification": "none",
        "subscriber_count": null,
    }))
}

fn chapters(response: &Value) -> Vec<Value> {
    let mut chapters = Vec::<(u64, Value)>::new();
    let panels = response.get("engagementPanels").and_then(Value::as_array);
    let panel = panels.into_iter().flatten().find(|panel| {
        panel
            .pointer("/engagementPanelSectionListRenderer/panelIdentifier")
            .and_then(Value::as_str)
            == Some("engagement-panel-macro-markers-description-chapters")
    });
    if let Some(panel) = panel {
        find_map(panel, "macroMarkersListItemRenderer", &mut |chapter| {
            let start = chapter
                .pointer("/onTap/watchEndpoint/startTimeSeconds")
                .and_then(Value::as_u64);
            if let (Some(start), Some(name)) = (start, chapter.get("title").and_then(text))
                && chapters.iter().all(|(known, _)| *known != start)
            {
                chapters.push((
                    start,
                    json!({ "name": name, "position": start, "thumbnail": [] }),
                ));
            }
            // Keep going: every chapter is wanted, not the first.
            None::<()>
        });
    }
    chapters.into_iter().map(|(_, chapter)| chapter).collect()
}

fn continuation(value: Option<&Value>) -> Option<&str> {
    find_map(value?, "continuationCommand", &mut |command| {
        command.get("token")?.as_str()
    })
}

/// The details in YouTube's `next` answer, or an error when it holds no video.
/// The description comes from the player where there is one: this answer
/// shortens the links in it.
pub(super) fn watch_page_details(
    video_id: &str,
    response: &Value,
    player: Option<&RustyVideoPlayer>,
) -> Result<RustyVideoDetails> {
    let page = response
        .pointer("/contents/twoColumnWatchNextResults")
        .context("no watch page in the answer")?;
    let sections = page
        .pointer("/results/results/contents")
        .and_then(Value::as_array)
        .context("no sections on the watch page")?;
    let section = |name: &str| sections.iter().find_map(|section| section.get(name));
    let primary = section("videoPrimaryInfoRenderer").context("no title on the watch page")?;
    let secondary = section("videoSecondaryInfoRenderer").context("no owner on the watch page")?;
    let comments = sections.iter().find(|section| {
        section
            .pointer("/itemSectionRenderer/sectionIdentifier")
            .and_then(Value::as_str)
            == Some("comment-item-section")
    });
    let related = page
        .pointer("/secondaryResults/secondaryResults/results")
        .and_then(Value::as_array)
        .and_then(|results| results.last());
    let views = primary.pointer("/viewCount/videoViewCountRenderer");
    let watched = player.map(|player| &player.details);
    let description = watched
        .and_then(|details| details.description.clone())
        .or_else(|| secondary.get("attributedDescription").and_then(text))
        .unwrap_or_default();
    let likes = find_map(
        primary.get("videoActions").unwrap_or(&Value::Null),
        "likeButtonViewModel",
        &mut |button| {
            find_map(button, "accessibilityText", &mut |label| {
                digits(label.as_str()?)
            })
        },
    );
    let visitor_data = response.pointer("/responseContext/visitorData");
    let pages = |token: Option<&str>| {
        json!({
            "count": null,
            "items": [],
            "ctoken": token,
            "visitor_data": visitor_data,
            "endpoint": "next",
        })
    };
    serde_json::from_value(json!({
        "id": video_id,
        "name": primary.get("title").and_then(text).unwrap_or_default(),
        "description": [TextComponent::Text { text: description, style: Style::default() }],
        "channel": owner(
            secondary.pointer("/owner/videoOwnerRenderer").unwrap_or(&Value::Null),
            player,
        ).context("no channel on the watch page")?,
        "view_count": views
            .and_then(|views| digits(&views.get("viewCount").and_then(text)?))
            .or_else(|| watched.and_then(|details| details.view_count))
            .unwrap_or_default(),
        "like_count": likes.and_then(|likes| u32::try_from(likes).ok()),
        // Only the text: `video_sort_key` reads its date.
        "publish_date": null,
        "publish_date_txt": primary.get("dateText").and_then(text),
        "is_live": views
            .and_then(|views| views.get("isLive"))
            .and_then(Value::as_bool)
            .unwrap_or_default(),
        "is_ccommons": false,
        "chapters": chapters(response),
        "recommended": pages(continuation(related)),
        "top_comments": pages(continuation(comments)),
        "latest_comments": pages(None),
        "visitor_data": visitor_data,
    }))
    .context("read the watch page")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustypipe::model::richtext::ToPlaintext;

    fn answer(owner: Value, view_count: Value) -> Value {
        json!({
            "responseContext": { "visitorData": "visitor" },
            "contents": { "twoColumnWatchNextResults": {
                "results": { "results": { "contents": [
                    { "videoPrimaryInfoRenderer": {
                        "title": { "runs": [{ "text": "An interview" }] },
                        "viewCount": { "videoViewCountRenderer": { "viewCount": view_count } },
                        "videoActions": { "menuRenderer": { "topLevelButtons": [
                            { "segmentedLikeDislikeButtonViewModel": { "likeButtonViewModel": {
                                "accessibilityText": "like this video along with 70,142 other people",
                            } } },
                        ] } },
                        "dateText": { "simpleText": "Nov 23, 2026" },
                    } },
                    { "videoSecondaryInfoRenderer": {
                        "owner": { "videoOwnerRenderer": owner },
                        "attributedDescription": { "content": "What it is about" },
                    } },
                    { "itemSectionRenderer": {
                        "sectionIdentifier": "comment-item-section",
                        "contents": [{ "continuationItemRenderer": { "continuationEndpoint": {
                            "continuationCommand": { "token": "comments" },
                        } } }],
                    } },
                ] } },
                "secondaryResults": { "secondaryResults": { "results": [
                    { "lockupViewModel": {} },
                    { "continuationItemRenderer": { "continuationEndpoint": {
                        "continuationCommand": { "token": "related" },
                    } } },
                ] } },
            } },
            "engagementPanels": [{ "engagementPanelSectionListRenderer": {
                "panelIdentifier": "engagement-panel-macro-markers-description-chapters",
                "content": [
                    { "macroMarkersListItemRenderer": {
                        "title": { "simpleText": "Intro" },
                        "onTap": { "watchEndpoint": { "startTimeSeconds": 0 } },
                    } },
                    { "macroMarkersListItemRenderer": {
                        "title": { "simpleText": "The bubble" },
                        "onTap": { "watchEndpoint": { "startTimeSeconds": 95 } },
                    } },
                ],
            } }],
        })
    }

    /// Each of these failed in rustypipe, and took the description and the
    /// comments with it.
    #[test]
    fn a_video_by_several_channels_belongs_to_the_first() {
        let collaborator = |id: &str, name: &str| {
            json!({ "listItemViewModel": { "title": {
                "content": name,
                "commandRuns": [{ "onTap": { "browseEndpoint": { "browseId": id } } }],
            } } })
        };
        let owner = json!({
            "attributedTitle": { "content": "First and Second" },
            "avatarStack": { "avatarViewModel": { "image": { "sources": [{ "url": "https://a/b" }] } } },
            "navigationEndpoint": { "showDialogCommand": { "listItems": [
                collaborator("UCfirst", "First"),
                collaborator("UCsecond", "Second"),
            ] } },
        });
        let details = watch_page_details(
            "4Unch--PmW0",
            &answer(owner, json!({ "simpleText": "6,752,580 views" })),
            None,
        )
        .unwrap();
        assert_eq!(details.channel.id, "UCfirst");
        assert_eq!(details.channel.name, "First");
        assert_eq!(details.channel.avatar[0].url, "https://a/b");
        assert_eq!(details.view_count, 6_752_580);
        assert_eq!(details.like_count, Some(70_142));
        assert_eq!(details.description.to_plaintext(), "What it is about");
        assert_eq!(details.publish_date_txt.as_deref(), Some("Nov 23, 2026"));
        assert_eq!(details.top_comments.ctoken.as_deref(), Some("comments"));
        assert_eq!(details.recommended.ctoken.as_deref(), Some("related"));
        let chapters = details
            .chapters
            .iter()
            .map(|chapter| (chapter.position, chapter.name.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(chapters, [(0, "Intro"), (95, "The bubble")]);
    }

    #[test]
    fn a_video_without_a_view_count_still_has_its_details() {
        let owner = json!({
            "title": { "runs": [{ "text": "Channel" }] },
            "thumbnail": { "thumbnails": [{ "url": "https://a/b", "width": 48, "height": 48 }] },
            "navigationEndpoint": { "browseEndpoint": { "browseId": "UCchannel" } },
        });
        let details = watch_page_details("4uTHTTU-pOE", &answer(owner, json!({})), None).unwrap();
        assert_eq!(details.channel.id, "UCchannel");
        assert_eq!(details.view_count, 0);
        assert_eq!(details.description.to_plaintext(), "What it is about");
    }

    #[test]
    fn an_answer_without_a_video_is_an_error() {
        assert!(watch_page_details("gone", &json!({ "contents": {} }), None).is_err());
    }
}
