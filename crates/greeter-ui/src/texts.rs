//! What the screen says, in Spanish or English.

/// Under the lock screen's padlock.
pub fn locked_text(lang: &str) -> &'static str {
    match lang {
        "es" => "Pantalla bloqueada",
        _ => "Locked",
    }
}

/// The login screen's line: how to go on (`presses` of one button, as at the lock screen).
pub fn hint_text(lang: &str, presses: u32) -> String {
    let es = lang == "es";
    match presses {
        0 | 1 => if es { "Pulsa un botón para continuar" } else { "Press a button to continue" }.into(),
        3 if es => "Pulsa el mismo botón tres veces".into(),
        3 => "Press the same button three times".into(),
        n if es => format!("Pulsa el mismo botón {n} veces"),
        n => format!("Press the same button {n} times"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_says_how_many_presses() {
        assert_eq!(hint_text("es", 3), "Pulsa el mismo botón tres veces");
        assert_eq!(hint_text("en", 2), "Press the same button 2 times");
        assert_eq!(hint_text("en", 1), "Press a button to continue");
    }
}
