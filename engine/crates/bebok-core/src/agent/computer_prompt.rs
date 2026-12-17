use crate::config::ResolvedConfig;

/// The heading the computer-use section starts with (tests and readers grep
/// for it).
pub const SECTION_HEADING: &str = "Computer use";

/// The computer-use section for the resolved config, or `None` when computer
/// use is disabled.
pub fn computer_use_section(cfg: &ResolvedConfig) -> Option<String> {
    if !cfg.computer_use.enabled {
        return None;
    }
    Some(render(cfg.computer_use.max_steps))
}

pub fn render(max_steps: u32) -> String {
    let mut s = String::new();
    s.push_str(SECTION_HEADING);
    s.push_str(":\n");
    s.push_str(
        "- You can drive the user's real desktop with the `computer` tool. Every action takes a \
         live screenshot of the screen; the screenshot is part of the result, so you see the \
         actual state of the screen after each step.\n\
         - A local vision model (MiniCPM-V) localizes UI elements, so you do not have to compute \
         coordinates yourself. To find an element, call `computer` with `action: \"locate\"` and \
         `instruction` naming the element in plain language (\"the Save button\"); it returns the \
         element's bounding box and center in screenshot pixels. Then call `action: \"click\"` \
         with the returned `cx`/`cy` and `coordinates: \"pixels\"`. `frame` defaults to true \
         (refreshes the screenshot first); pass `frame: false` to reuse the latest streamed \
         frame.\n\
         - Single-step mode: the local 1B vision model may also run one small self-contained \
         step on its own (a single click or type on a clearly described target in a visible \
         window), but it cannot plan: it does no multi-step reasoning, 1B accuracy degrades on \
         dense UIs and on small or unlabeled targets, the first vision encode costs roughly 9 s \
         on CPU, and it needs the fixed prompt shape (a plain-language instruction, not a \
         coordinate list). The recommended division of labour: the big model plans and decides \
         every step (it reads the screenshot), while the local vision model only localizes.\n\
         - Actions: `screenshot` (observe only), `locate` (find an element by description), \
         `click`, `double_click`, `move`, `drag`, `type`, `key`, `scroll`, `wait`. Prefer one \
         small, verifiable step at a time: act, look at the screenshot, then decide the next \
         step.\n",
    );
    s.push_str(&format!(
        "- Step cap: a single task is limited to {max_steps} actions. Plan the shortest path to \
         the goal; if you run out of steps, report what is still missing instead of looping.\n",
    ));
    s.push_str(
        "- The tool asks the user for permission by default before acting on the screen; a \
         refusal means stop and ask how to proceed rather than retrying.\n\
         - Emergency stop: the user can abort at any time. If a screenshot shows the wrong window \
         focused, an unexpected dialog or anything destructive pending, stop and ask instead of \
         clicking through it.\n",
    );
    s.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ResolvedConfig;

    #[test]
    fn section_follows_the_resolved_config() {
        let mut off = ResolvedConfig::default();
        off.computer_use.enabled = false;
        assert!(computer_use_section(&off).is_none());

        let mut on = ResolvedConfig::default();
        on.computer_use.enabled = true;
        on.computer_use.max_steps = 7;
        let section = computer_use_section(&on).unwrap();
        assert!(section.starts_with(SECTION_HEADING));
        assert!(section.contains("7 actions"));
        assert!(section.contains("MiniCPM-V"));
        assert!(section.contains("locate"));
        assert!(section.contains("pixels"));
    }
}
