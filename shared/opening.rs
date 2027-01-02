//! What a `didStart` says about permissions, which the SDK does not pass on.

use serde_json::Value;

/// What the user wants a session to do without asking when it opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Permissions {
    /// The CLI judges what is safe and asks about the rest.
    Auto,
    /// Never ask.
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Opening {
    /// `None` leaves the session to what the CLI itself is set to.
    pub permissions: Option<Permissions>,
    /// Nobody is there to answer: a session that cannot open with
    /// [`Permissions::Full`] fails its prompt instead of asking.
    pub unattended: bool,
    /// The values of a setting may carry `access`. Lithe refuses the whole
    /// report when it does not know the field.
    pub setting_access: bool,
}

impl Opening {
    /// Reads the parameters of a `didStart`; `Null` says nothing. A session
    /// that runs unattended cannot wait for an answer, whatever the user's
    /// default is.
    pub fn of(params: &Value) -> Self {
        let unattended = params["unattended"] == true;
        let permissions = match params["permissions"].as_str() {
            _ if unattended => Some(Permissions::Full),
            Some("full") => Some(Permissions::Full),
            Some("auto") => Some(Permissions::Auto),
            _ => None,
        };
        Self {
            permissions,
            unattended,
            setting_access: params["settingAccess"] == true,
        }
    }
}

/// Adds what the mode `value` lets the agent do, for Lithe to tell the modes
/// apart: `ask`, `edit`, `plan`, `auto`, `full` or `deny`.
pub fn set_access(value: &mut Value, access: Option<&str>) {
    if let Some(access) = access {
        value["access"] = access.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_unattended_session_never_asks() {
        let permissions = |params: Value| Opening::of(&params).permissions;
        assert_eq!(Opening::of(&Value::Null), Opening::default());
        assert_eq!(permissions(json!({ "permissions": "other" })), None);
        assert_eq!(
            permissions(json!({ "permissions": "auto" })),
            Some(Permissions::Auto)
        );
        assert_eq!(
            permissions(json!({ "permissions": "full" })),
            Some(Permissions::Full)
        );
        assert_eq!(
            permissions(json!({ "permissions": "auto", "unattended": true })),
            Some(Permissions::Full)
        );
    }
}
