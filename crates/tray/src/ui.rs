//! The windows, written in Slint (`ui/*.slint`, compiled into Rust by this macro).

slint::slint! {
    #[edition = "1.19"]
    export { Flyout, Row } from "ui/flyout.slint";
    export { SettingsWindow, AccountRow } from "ui/settings.slint";
}
