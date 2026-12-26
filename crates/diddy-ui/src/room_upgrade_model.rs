use diddy_core::RoomVersions;

/// The row's title.
pub fn row_title(is_space: bool) -> &'static str {
    if is_space {
        diddy_i18n::t!("Upgrade Space")
    } else {
        diddy_i18n::t!("Upgrade Room")
    }
}

/// The title of the dialog.
pub fn dialog_title(is_space: bool) -> &'static str {
    if is_space {
        diddy_i18n::t!("Space Upgrade")
    } else {
        diddy_i18n::t!("Room Upgrade")
    }
}

/// Under the row's title while nothing replaced the room.
pub fn current_version_text(version: Option<&str>) -> String {
    match version.map(str::trim).filter(|version| !version.is_empty()) {
        Some(version) => diddy_i18n::t!("Current version: {{version}}.", version = version),
        None => diddy_i18n::t!("The room version is not known.").to_owned(),
    }
}

/// Under the row's title once the room was replaced: the administrators'
/// message, or the standard one.
pub fn replaced_text(body: Option<&str>, is_space: bool) -> String {
    match body.map(str::trim).filter(|body| !body.is_empty()) {
        Some(body) => body.to_owned(),
        None => {
            if is_space {
                diddy_i18n::t!("This space has been replaced!").to_owned()
            } else {
                diddy_i18n::t!("This room has been replaced!").to_owned()
            }
        }
    }
}

/// The button that goes to the replacement.
pub fn open_label(is_space: bool) -> &'static str {
    if is_space {
        diddy_i18n::t!("Open New Space")
    } else {
        diddy_i18n::t!("Open New Room")
    }
}

/// The button that joins the replacement first.
pub fn join_label(is_space: bool) -> &'static str {
    if is_space {
        diddy_i18n::t!("Join New Space")
    } else {
        diddy_i18n::t!("Join New Room")
    }
}

/// "Upgrade this room to version 11?"
pub fn confirm_title(version: &str, is_space: bool) -> String {
    if is_space {
        diddy_i18n::t!(
            "Upgrade this space to version {{version}}?",
            version = version
        )
    } else {
        diddy_i18n::t!(
            "Upgrade this room to version {{version}}?",
            version = version
        )
    }
}

/// What the upgrade does to the people in the room.
pub fn confirm_text(is_space: bool) -> String {
    if is_space {
        diddy_i18n::t!(
            "A new space replaces this one. Members have to join the new space; this one stays readable."
        ).to_owned()
    } else {
        diddy_i18n::t!(
            "A new room replaces this one. Members have to join the new room; this one stays readable."
        ).to_owned()
    }
}

/// Above what is left to do in the spaces that list the room.
pub fn upgraded_title(is_space: bool) -> &'static str {
    if is_space {
        diddy_i18n::t!("Space upgraded")
    } else {
        diddy_i18n::t!("Room upgraded")
    }
}

/// The warning above the version picker.
pub const IRREVERSIBLE: &str = diddy_i18n::t_mark!("This action is irreversible!");

/// The versions the picker offers, oldest first. Without an answer from the
/// server there is nothing to choose from.
pub fn version_options(versions: &RoomVersions) -> Vec<String> {
    let mut options = versions.available.clone();
    if !versions.default.is_empty() && !options.contains(&versions.default) {
        options.push(versions.default.clone());
    }
    options
}

/// The version the picker starts on: the server's default, or the newest one
/// it offers.
pub fn default_version(versions: &RoomVersions) -> Option<String> {
    let options = version_options(versions);
    if options.contains(&versions.default) {
        Some(versions.default.clone())
    } else {
        options.last().cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(default: &str, available: &[&str]) -> RoomVersions {
        RoomVersions {
            default: default.to_owned(),
            available: available.iter().map(ToString::to_string).collect(),
        }
    }

    #[test]
    fn the_confirmation_reads_like_the_previous_client() {
        assert_eq!(
            confirm_title("11", false),
            "Upgrade this room to version 11?"
        );
        assert_eq!(
            confirm_title("12", true),
            "Upgrade this space to version 12?"
        );
        assert_eq!(
            confirm_text(false),
            "A new room replaces this one. Members have to join the new room; this one stays \
             readable."
        );
        assert!(confirm_text(true).starts_with("A new space replaces this one."));
    }

    #[test]
    fn rooms_and_spaces_have_their_own_titles() {
        assert_eq!(row_title(false), "Upgrade Room");
        assert_eq!(row_title(true), "Upgrade Space");
        assert_eq!(dialog_title(false), "Room Upgrade");
        assert_eq!(dialog_title(true), "Space Upgrade");
        assert_eq!(open_label(false), "Open New Room");
        assert_eq!(open_label(true), "Open New Space");
        assert_eq!(join_label(true), "Join New Space");
    }

    #[test]
    fn the_row_says_the_version_or_that_the_room_was_replaced() {
        assert_eq!(current_version_text(Some("10")), "Current version: 10.");
        assert_eq!(current_version_text(None), "The room version is not known.");
        assert_eq!(
            current_version_text(Some(" ")),
            "The room version is not known."
        );
        assert_eq!(replaced_text(None, false), "This room has been replaced!");
        assert_eq!(
            replaced_text(Some(" "), true),
            "This space has been replaced!"
        );
        assert_eq!(replaced_text(Some("Moved to v12"), false), "Moved to v12");
    }

    #[test]
    fn the_picker_starts_on_the_servers_default() {
        let offered = versions("10", &["6", "9", "10", "11"]);
        assert_eq!(default_version(&offered).as_deref(), Some("10"));
        assert_eq!(version_options(&offered), ["6", "9", "10", "11"]);
    }

    #[test]
    fn a_default_the_list_forgot_is_still_offered() {
        let offered = versions("10", &["9"]);
        assert_eq!(version_options(&offered), ["9", "10"]);
        assert_eq!(default_version(&offered).as_deref(), Some("10"));
    }

    #[test]
    fn without_a_default_the_newest_is_chosen() {
        let offered = versions("", &["9", "10"]);
        assert_eq!(default_version(&offered).as_deref(), Some("10"));
        assert_eq!(default_version(&RoomVersions::default()), None);
        assert!(version_options(&RoomVersions::default()).is_empty());
    }
}
