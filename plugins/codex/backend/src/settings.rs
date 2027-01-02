//! The session settings the user may change: the model, the reasoning
//! effort, the permissions profile and who reviews approval requests, as
//! Lithe's `configOptions`.
//!
//! Codex lists its models with `model/list`, page by page; a hidden model is
//! skipped. Each model names the reasoning efforts it supports and its
//! default one. A choice goes with the next `turn/start`, whose `model`,
//! `effort`, `permissions` and `approvalsReviewer` hold for that turn and the
//! ones after it, so a setting picked while a turn runs takes effect with the
//! next prompt.
//!
//! The permissions profiles are the ones Codex lists with
//! `permissionProfile/list`: its built-in ones and those the user's
//! configuration defines, so the plugin keeps no list of its own. The
//! built-in ones are named as Codex's own `/permissions` picker names them,
//! since Codex lists them without a description. The profile in force comes
//! from `activePermissionProfile` of the thread's answer and of
//! `thread/settings/updated`. As in that picker, the workspace profile comes
//! twice: asking the user, and with Codex's reviewer agent approving for
//! them; the reviewer is a setting of its own only for other profiles. A
//! profile the user's requirements do not allow, or permissions no profile
//! names, are shown while in force so the user can leave them. The reviewer
//! is one of the values `approvalsReviewer` takes.

use serde_json::{json, Value};

use crate::opening::set_access;
use crate::text::label;

/// The model setting's ID.
pub const MODEL: &str = "model";
/// The reasoning effort setting's ID.
pub const EFFORT: &str = "effort";
/// The permissions profile setting's ID.
pub const PERMISSIONS: &str = "permissions";
/// The approvals reviewer setting's ID.
pub const REVIEWER: &str = "reviewer";
/// Codex's built-in profiles, named and described as its `/permissions`
/// picker names them.
const BUILT_IN: &[(&str, &str, &str)] = &[
    (
        ":read-only",
        "Read Only",
        "Codex can read files in the current workspace. Approval is required to edit files or access the internet.",
    ),
    (
        WORKSPACE,
        "Ask for approval",
        "Codex can read and edit files in the current workspace, and run commands. Approval is required to access the internet or edit other files.",
    ),
    (
        FULL_ACCESS,
        "Full Access",
        "Codex can edit files outside this workspace and access the internet without asking for approval.",
    ),
];
const WORKSPACE: &str = ":workspace";
/// The built-in profile that runs anything without asking.
pub const FULL_ACCESS: &str = ":danger-full-access";
/// The workspace profile with the reviewer agent, as Codex's picker names it;
/// no profile ID has parentheses.
pub const APPROVE_FOR_ME: &str = "(approve-for-me)";
const AUTO_REVIEW: &str = "auto_review";
/// The value shown while Codex names no profile for the thread's
/// permissions; no profile ID has parentheses.
const CUSTOM: (&str, &str, &str) = (
    "(custom)",
    "Custom permissions",
    "The sandbox and approval policy your Codex configuration sets",
);
/// The reviewers `approvalsReviewer` takes, with their names and
/// descriptions.
const REVIEWERS: &[(&str, &str, &str)] = &[
    ("user", "You", "Codex asks you to approve"),
    (
        AUTO_REVIEW,
        "Auto-review",
        "A reviewer agent approves or denies requests in your place",
    ),
];
/// Values of one setting (contract limit).
const MAX_VALUES: usize = 128;
/// Longest ID, name or description (contract limit).
const MAX_LABEL: usize = 1024;
/// Pages of `model/list` read; the models listed by then are offered.
pub const MAX_PAGES: usize = 8;
/// Codex's efforts from least to most; an effort it adds later is listed
/// after them, in Codex's order.
const EFFORT_ORDER: &[&str] = &[
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

/// A reasoning effort a model supports.
#[derive(Debug, Clone, PartialEq)]
pub struct Effort {
    pub value: String,
    pub description: Option<String>,
}

/// A model Codex offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// What `turn/start` takes as `model`.
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    /// Codex picks it when the user configured no model.
    pub default: bool,
    pub default_effort: Option<String>,
    /// From least to most.
    pub efforts: Vec<Effort>,
}

/// An ID or value Core accepts: 1 to 1 KiB on one line, kept as Codex wrote
/// it, since Codex is sent it back.
fn value(text: Option<&str>) -> Option<String> {
    text.filter(|text| (1..=MAX_LABEL).contains(&text.len()) && !text.chars().any(char::is_control))
        .map(str::to_string)
}

/// Where `effort` falls in Codex's order; an effort it adds later comes last.
pub(crate) fn effort_rank(effort: &str) -> usize {
    EFFORT_ORDER
        .iter()
        .position(|known| *known == effort)
        .unwrap_or(EFFORT_ORDER.len())
}

/// The name shown for an effort.
pub(crate) fn effort_name(effort: &str) -> String {
    match effort {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Max",
        "ultra" => "Ultra",
        other => other,
    }
    .to_string()
}

fn model(item: &Value) -> Option<Model> {
    if item["hidden"] == true {
        return None;
    }
    let slug = value(item["model"].as_str()).or_else(|| value(item["id"].as_str()))?;
    let mut efforts: Vec<Effort> = Vec::new();
    for effort in item["supportedReasoningEfforts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(name) = value(effort["reasoningEffort"].as_str()) else {
            continue;
        };
        if efforts.iter().any(|known| known.value == name) {
            continue;
        }
        efforts.push(Effort {
            value: name,
            description: effort["description"]
                .as_str()
                .and_then(|text| label(text, MAX_LABEL)),
        });
    }
    efforts.sort_by_key(|effort| effort_rank(&effort.value));
    efforts.truncate(MAX_VALUES);
    Some(Model {
        name: item["displayName"]
            .as_str()
            .and_then(|text| label(text, MAX_LABEL))
            .unwrap_or_else(|| slug.clone()),
        value: slug,
        description: item["description"]
            .as_str()
            .and_then(|text| label(text, MAX_LABEL)),
        default: item["isDefault"] == true,
        default_effort: value(item["defaultReasoningEffort"].as_str()),
        efforts,
    })
}

/// The models of one `model/list` answer and the cursor of the next page.
pub fn page(result: &Value) -> (Vec<Model>, Option<String>) {
    let models = result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(model)
        .collect();
    (models, value(result["nextCursor"].as_str()))
}

/// Adds a page's models to `models`, skipping ones already listed; at most
/// [`MAX_VALUES`] are kept.
pub fn extend(models: &mut Vec<Model>, page: Vec<Model>) {
    for model in page {
        if models.len() >= MAX_VALUES {
            return;
        }
        if !models.iter().any(|known| known.value == model.value) {
            models.push(model);
        }
    }
}

/// The model the thread uses: the one Codex named, else its default.
pub fn current_model<'a>(models: &'a [Model], model: Option<&'a str>) -> Option<&'a str> {
    model.or_else(|| {
        models
            .iter()
            .find(|model| model.default)
            .or(models.first())
            .map(|model| model.value.as_str())
    })
}

/// The effort to use with `model`: `effort` when the model supports it,
/// else the model's default, else its first. `None` when the model lists
/// no efforts.
pub fn effort_for(models: &[Model], model: &str, effort: Option<&str>) -> Option<String> {
    let model = models.iter().find(|known| known.value == model)?;
    let supported = |value: &str| model.efforts.iter().any(|known| known.value == value);
    effort
        .filter(|effort| supported(effort))
        .or(model
            .default_effort
            .as_deref()
            .filter(|effort| supported(effort)))
        .or(model.efforts.first().map(|effort| effort.value.as_str()))
        .map(str::to_string)
}

/// A permissions profile Codex lists.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// What `turn/start` takes as `permissions`.
    pub id: String,
    pub description: Option<String>,
    /// The user's requirements allow picking it.
    pub allowed: bool,
}

/// The profiles of one `permissionProfile/list` answer and the cursor of the
/// next page.
pub fn profile_page(result: &Value) -> (Vec<Profile>, Option<String>) {
    let profiles = result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(Profile {
                id: value(item["id"].as_str())?,
                description: item["description"]
                    .as_str()
                    .and_then(|text| label(text, MAX_LABEL)),
                allowed: item["allowed"] == true,
            })
        })
        .collect();
    (profiles, value(result["nextCursor"].as_str()))
}

/// Adds a page's profiles to `profiles`, skipping ones already listed; at
/// most [`MAX_VALUES`] are kept.
pub fn extend_profiles(profiles: &mut Vec<Profile>, page: Vec<Profile>) {
    for profile in page {
        if profiles.len() >= MAX_VALUES {
            return;
        }
        if !profiles.iter().any(|known| known.id == profile.id) {
            profiles.push(profile);
        }
    }
}

/// What the thread may do without asking, as Codex reports it, and the
/// profiles it lists.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Access {
    /// From `permissionProfile/list`; `None` until listed.
    pub profiles: Option<Vec<Profile>>,
    /// Codex reported which profile, if any, the thread has.
    pub known: bool,
    /// The thread's profile; `None` while Codex names none.
    pub profile: Option<String>,
    /// Who reviews approval requests; `None` until Codex reports it.
    pub reviewer: Option<String>,
    /// Lithe takes `access` with a value.
    pub named: bool,
}

impl Access {
    /// Takes the profile and reviewer a thread's answer or `threadSettings`
    /// names. `activePermissionProfile` is null while no profile names the
    /// thread's permissions; an answer without it says nothing of them.
    pub fn report(&mut self, fields: &Value) {
        if let Some(active) = fields.get("activePermissionProfile") {
            self.known = true;
            self.profile = value(active["id"].as_str());
        }
        if let Some(reviewer) = value(fields["approvalsReviewer"].as_str()) {
            self.reviewer = Some(reviewer);
        }
    }

    /// Takes the user's pick of a profile [`Access::offers`].
    pub fn pick(&mut self, value: &str) {
        let (profile, reviewer) = match value {
            APPROVE_FOR_ME => (WORKSPACE, Some(AUTO_REVIEW)),
            WORKSPACE => (WORKSPACE, Some("user")),
            other => (other, None),
        };
        self.profile = Some(profile.to_string());
        if let Some(reviewer) = reviewer {
            self.reviewer = Some(reviewer.to_string());
        }
    }

    fn approves_for_user(&self) -> bool {
        self.profile.as_deref() == Some(WORKSPACE) && self.reviewer.as_deref() == Some(AUTO_REVIEW)
    }

    /// Whether the user may pick `value` for `setting`: a listed profile the
    /// requirements allow or a known reviewer.
    pub fn offers(&self, setting: &str, value: &str) -> bool {
        match setting {
            PERMISSIONS => self.profiles.iter().flatten().any(|profile| {
                let id = if value == APPROVE_FOR_ME {
                    WORKSPACE
                } else {
                    value
                };
                profile.id == id && profile.allowed
            }),
            REVIEWER => REVIEWERS.iter().any(|(known, _, _)| *known == value),
            _ => false,
        }
    }
}

/// The name and description of profile `id`: Codex's words for a built-in
/// one, else its ID and the description Codex lists.
fn profile_value(id: &str, listed: Option<&Profile>, named: bool) -> Value {
    let built_in = BUILT_IN.iter().find(|(known, _, _)| *known == id);
    let name = built_in.map_or(id, |(_, name, _)| name);
    let description = listed
        .and_then(|profile| profile.description.as_deref())
        .or(built_in.map(|(_, _, description)| *description));
    let mut entry = json!({ "value": id, "name": name });
    if let Some(description) = description {
        entry["description"] = description.into();
    }
    if named {
        set_access(
            &mut entry,
            match id {
                ":read-only" => Some("ask"),
                WORKSPACE => Some("edit"),
                FULL_ACCESS => Some("full"),
                _ => None,
            },
        );
    }
    entry
}

fn profile_option(access: &Access) -> Option<Value> {
    let profiles = access.profiles.as_ref().filter(|_| access.known)?;
    let mut values: Vec<Value> = Vec::new();
    let current = match access.profile.as_deref() {
        Some(id) => {
            let listed = profiles.iter().find(|profile| profile.id == id);
            if !listed.is_some_and(|profile| profile.allowed) {
                values.push(profile_value(id, listed, access.named));
            }
            if access.approves_for_user() && listed.is_some_and(|profile| profile.allowed) {
                APPROVE_FOR_ME
            } else {
                id
            }
        }
        None => {
            let (id, name, description) = CUSTOM;
            values.push(json!({ "value": id, "name": name, "description": description }));
            id
        }
    };
    for profile in profiles.iter().filter(|profile| profile.allowed) {
        values.push(profile_value(&profile.id, Some(profile), access.named));
        if profile.id == WORKSPACE {
            let mut approve = json!({ "value": APPROVE_FOR_ME, "name": "Approve for me",
                "description": "Only ask for actions detected as potentially unsafe" });
            if access.named {
                set_access(&mut approve, Some("auto"));
            }
            values.push(approve);
        }
    }
    values.truncate(MAX_VALUES);
    Some(
        json!({ "id": PERMISSIONS, "name": "Permissions", "category": "mode",
        "currentValue": current, "options": values }),
    )
}

fn reviewer_option(access: &Access) -> Option<Value> {
    let current = access.reviewer.as_deref()?;
    if access
        .profile
        .as_deref()
        .is_some_and(|profile| [WORKSPACE, FULL_ACCESS].contains(&profile))
        && access.offers(PERMISSIONS, WORKSPACE)
    {
        return None;
    }
    let mut values: Vec<Value> = Vec::new();
    if !REVIEWERS.iter().any(|(known, _, _)| *known == current) {
        values.push(json!({ "value": current, "name": current }));
    }
    for (known, name, description) in REVIEWERS {
        values.push(json!({ "value": known, "name": name, "description": description }));
    }
    Some(json!({ "id": REVIEWER, "name": "Approvals reviewer",
        "currentValue": current, "options": values }))
}

fn described(mut entry: Value, description: &Option<String>) -> Value {
    if let Some(description) = description {
        entry["description"] = description.as_str().into();
    }
    entry
}

/// The `configOptions` event for the thread's `model`, `effort` and
/// `access`, or `None` while none is known. `models` is `None` until listed;
/// without models there is no model to pick. A model Codex uses but does not
/// list, such as a hidden one, is offered first so the current value is one
/// of the values; its efforts are unknown, so no effort is offered with it.
pub fn options(
    models: Option<&[Model]>,
    model: Option<&str>,
    effort: Option<&str>,
    access: &Access,
) -> Option<Value> {
    let mut settings = models
        .map(|models| model_options(models, model, effort))
        .unwrap_or_default();
    settings.extend(profile_option(access));
    settings.extend(reviewer_option(access));
    (!settings.is_empty()).then(|| json!({ "kind": "configOptions", "configOptions": settings }))
}

fn model_options(models: &[Model], model: Option<&str>, effort: Option<&str>) -> Vec<Value> {
    if models.is_empty() {
        return Vec::new();
    }
    let Some(current) =
        current_model(models, model).filter(|current| value(Some(current)).is_some())
    else {
        return Vec::new();
    };
    let mut values: Vec<Value> = Vec::new();
    if !models.iter().any(|known| known.value == current) {
        values.push(json!({ "value": current, "name": current }));
    }
    for known in models.iter().take(MAX_VALUES - values.len()) {
        values.push(described(
            json!({ "value": known.value, "name": known.name }),
            &known.description,
        ));
    }
    let mut settings = vec![json!({
        "id": MODEL,
        "name": "Model",
        "category": "model",
        "currentValue": current,
        "options": values,
    })];
    if let (Some(listed), Some(chosen)) = (
        models.iter().find(|known| known.value == current),
        effort_for(models, current, effort),
    ) {
        let efforts: Vec<Value> = listed
            .efforts
            .iter()
            .map(|known| {
                described(
                    json!({ "value": known.value, "name": effort_name(&known.value) }),
                    &known.description,
                )
            })
            .collect();
        settings.push(json!({
            "id": EFFORT,
            "name": "Reasoning effort",
            "category": "thoughtLevel",
            "currentValue": chosen,
            "options": efforts,
        }));
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed() -> Vec<Model> {
        let (models, next) = page(&json!({
            "data": [
                { "id": "gpt-5.5", "model": "gpt-5.5", "displayName": "GPT-5.5",
                  "description": "Frontier model", "isDefault": true, "hidden": false,
                  "defaultReasoningEffort": "medium",
                  "supportedReasoningEfforts": [
                      { "reasoningEffort": "xhigh", "description": "Hardest problems" },
                      { "reasoningEffort": "low", "description": "Fast" },
                      { "reasoningEffort": "medium", "description": "Balanced" },
                      { "reasoningEffort": "high", "description": "Thorough" },
                      { "reasoningEffort": "low", "description": "Again" }
                  ] },
                { "id": "mini", "model": "gpt-5.5-mini", "displayName": "GPT-5.5 mini",
                  "isDefault": false, "hidden": false, "defaultReasoningEffort": "low",
                  "supportedReasoningEfforts": [{ "reasoningEffort": "low", "description": "Fast" }] },
                { "id": "secret", "model": "secret", "displayName": "Secret", "hidden": true },
                { "id": "bad\nline", "displayName": "Bad" }
            ],
            "nextCursor": "page-2"
        }));
        assert_eq!(next.as_deref(), Some("page-2"));
        models
    }

    #[test]
    fn a_page_keeps_visible_models_with_efforts_from_least_to_most() {
        let models = listed();
        let slugs: Vec<&str> = models.iter().map(|model| model.value.as_str()).collect();
        assert_eq!(slugs, ["gpt-5.5", "gpt-5.5-mini"]);
        let efforts: Vec<&str> = models[0]
            .efforts
            .iter()
            .map(|effort| effort.value.as_str())
            .collect();
        assert_eq!(efforts, ["low", "medium", "high", "xhigh"]);

        let mut all = models.clone();
        extend(&mut all, models);
        assert_eq!(all.len(), 2, "a model listed twice is kept once");
    }

    #[test]
    fn the_options_name_the_model_and_its_efforts() {
        let models = listed();
        let event = options(
            Some(&models),
            Some("gpt-5.5"),
            Some("high"),
            &Access::default(),
        )
        .expect("options");
        assert_eq!(event["kind"], "configOptions");
        let settings = event["configOptions"].as_array().expect("settings");
        assert_eq!(settings[0]["id"], MODEL);
        assert_eq!(settings[0]["category"], "model");
        assert_eq!(settings[0]["currentValue"], "gpt-5.5");
        assert_eq!(
            settings[0]["options"][0],
            json!({ "value": "gpt-5.5", "name": "GPT-5.5", "description": "Frontier model" })
        );
        assert_eq!(settings[1]["id"], EFFORT);
        assert_eq!(settings[1]["category"], "thoughtLevel");
        assert_eq!(settings[1]["currentValue"], "high");
        assert_eq!(
            settings[1]["options"][3],
            json!({ "value": "xhigh", "name": "Extra high", "description": "Hardest problems" })
        );
    }

    #[test]
    fn an_unknown_effort_falls_back_and_an_unlisted_model_has_no_efforts() {
        let models = listed();
        // No model named: Codex's default; no effort named: the default effort.
        let event = options(Some(&models), None, None, &Access::default()).expect("options");
        assert_eq!(event["configOptions"][0]["currentValue"], "gpt-5.5");
        assert_eq!(event["configOptions"][1]["currentValue"], "medium");
        // The mini model does not support high: its default instead.
        assert_eq!(
            effort_for(&models, "gpt-5.5-mini", Some("high")).as_deref(),
            Some("low")
        );

        let event = options(
            Some(&models),
            Some("secret"),
            Some("high"),
            &Access::default(),
        )
        .expect("options");
        let settings = event["configOptions"].as_array().expect("settings");
        assert_eq!(settings.len(), 1);
        assert_eq!(
            settings[0]["options"][0],
            json!({ "value": "secret", "name": "secret" })
        );
        assert_eq!(settings[0]["options"].as_array().map(Vec::len), Some(3));

        assert_eq!(options(Some(&[]), None, None, &Access::default()), None);
        assert_eq!(
            options(Some(&[]), Some("gpt-5.5"), None, &Access::default()),
            None,
            "without a listing there is no model to pick"
        );
    }

    fn access() -> Access {
        let (mut profiles, next) = profile_page(&json!({ "data": [
            { "id": ":read-only", "allowed": true },
            { "id": ":workspace", "allowed": true },
            { "id": ":danger-full-access", "allowed": true },
            { "id": "locked", "description": "Only the docs folder", "allowed": false },
        ], "nextCursor": "page-2" }));
        assert_eq!(next.as_deref(), Some("page-2"));
        let (page, next) = profile_page(&json!({ "data": [
            { "id": "docs", "description": "Write only under docs/", "allowed": true },
            { "id": ":workspace", "allowed": true },
            { "id": "bad\nline", "allowed": true },
        ] }));
        assert_eq!(next, None);
        extend_profiles(&mut profiles, page);
        let mut access = Access {
            profiles: Some(profiles),
            ..Access::default()
        };
        access.report(&json!({ "activePermissionProfile": { "id": ":workspace" },
            "approvalsReviewer": "user" }));
        access
    }

    fn values(setting: &Value) -> Vec<&str> {
        setting["options"]
            .as_array()
            .expect("values")
            .iter()
            .filter_map(|value| value["value"].as_str())
            .collect()
    }

    #[test]
    fn the_profiles_are_the_ones_codex_lists_named_as_codex_names_them() {
        let mut access = access();
        let event = options(None, None, None, &access).expect("options");
        let settings = event["configOptions"].as_array().expect("settings");
        assert_eq!(settings.len(), 1, "no model and no reviewer");
        let profile = &settings[0];
        assert_eq!(profile["id"], PERMISSIONS);
        assert_eq!(profile["category"], "mode");
        assert_eq!(profile["currentValue"], ":workspace");
        // A profile the requirements do not allow is not offered; one the
        // user defined is, with its own description.
        assert_eq!(
            values(profile),
            [
                ":read-only",
                ":workspace",
                APPROVE_FOR_ME,
                FULL_ACCESS,
                "docs"
            ]
        );
        assert_eq!(profile["options"][1]["name"], "Ask for approval");
        assert!(
            !event.to_string().contains("access\":"),
            "Lithe did not ask"
        );
        access.named = true;
        let named = options(None, None, None, &access).expect("options");
        let named: Vec<&Value> = named["configOptions"][0]["options"]
            .as_array()
            .expect("values")
            .iter()
            .map(|value| &value["access"])
            .collect();
        assert_eq!(json!(named), json!(["ask", "edit", "auto", "full", null]));
        access.named = false;
        assert_eq!(
            profile["options"][4],
            json!({ "value": "docs", "name": "docs", "description": "Write only under docs/" })
        );
        // The reviewer is part of the workspace profile's choices.
        access.pick(APPROVE_FOR_ME);
        let event = options(None, None, None, &access).expect("options");
        assert_eq!(event["configOptions"][0]["currentValue"], APPROVE_FOR_ME);
        access.pick(WORKSPACE);
        assert_eq!(access.reviewer.as_deref(), Some("user"));
        access.pick(":read-only");
        let event = options(None, None, None, &access).expect("options");
        let reviewer = &event["configOptions"][1];
        assert_eq!(reviewer["id"], REVIEWER);
        assert_eq!(reviewer.get("category"), None);
        assert_eq!(reviewer["currentValue"], "user");
        assert_eq!(values(reviewer), ["user", "auto_review"]);

        assert!(access.offers(PERMISSIONS, "docs"));
        assert!(access.offers(PERMISSIONS, FULL_ACCESS));
        assert!(access.offers(PERMISSIONS, APPROVE_FOR_ME));
        assert!(!access.offers(PERMISSIONS, "locked"));
        assert!(!access.offers(PERMISSIONS, CUSTOM.0));
        assert!(access.offers(REVIEWER, "auto_review"));
        assert!(!access.offers(REVIEWER, "guardian_subagent"));

        // A profile in force that is not allowed is shown first so the user
        // can leave it.
        access.report(&json!({ "activePermissionProfile": { "id": "locked" },
            "approvalsReviewer": "guardian_subagent" }));
        let event = options(None, None, None, &access).expect("options");
        let profile = &event["configOptions"][0];
        assert_eq!(profile["currentValue"], "locked");
        assert_eq!(profile["options"][0]["name"], "locked");
        assert_eq!(values(profile).len(), 6);
        let reviewer = &event["configOptions"][1];
        assert_eq!(
            values(reviewer),
            ["guardian_subagent", "user", "auto_review"]
        );

        // An answer that does not name the profile keeps the one known.
        access.report(&json!({ "approvalsReviewer": "user" }));
        assert_eq!(access.profile.as_deref(), Some("locked"));
        // Permissions no profile names are shown as custom.
        access.report(&json!({ "activePermissionProfile": null }));
        let event = options(None, None, None, &access).expect("options");
        let profile = &event["configOptions"][0];
        assert_eq!(profile["currentValue"], CUSTOM.0);
        assert_eq!(profile["options"][0]["name"], "Custom permissions");
    }

    #[test]
    fn without_a_listing_no_profile_is_offered() {
        let mut access = Access::default();
        access.report(&json!({ "activePermissionProfile": { "id": ":workspace" } }));
        assert_eq!(options(None, None, None, &access), None);
        assert!(!access.offers(PERMISSIONS, ":workspace"));
        let listed_none = Access {
            profiles: Some(Vec::new()),
            ..access
        };
        let event = options(None, None, None, &listed_none).expect("options");
        assert_eq!(values(&event["configOptions"][0]), [":workspace"]);
        // An answer that does not say which profile the thread has offers none.
        let unknown = Access {
            profiles: listed_none.profiles,
            ..Access::default()
        };
        assert_eq!(options(None, None, None, &unknown), None);
    }
}
