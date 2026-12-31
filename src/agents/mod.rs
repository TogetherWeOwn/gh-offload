const CLAUDE_SMOKE: &str = include_str!("../../templates/agents/claude-smoke.yml");

pub(crate) fn render_claude_smoke() -> String {
    CLAUDE_SMOKE.replace("\r\n", "\n")
}
