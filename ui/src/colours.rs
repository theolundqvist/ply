use super::*;

pub const NAMES: [&str; 5] = ["Background", "Text", "Accent", "Code", "Links"];
const DEFAULTS: [u32; 5] = [BG, FG, ACCENT, chat::CODE, chat::LINK];

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Colours(pub [u32; 5]);
impl Default for Colours {
    fn default() -> Self {
        Self(DEFAULTS)
    }
}
impl Global for Colours {}

impl Colours {
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }
    pub fn accent(self) -> u32 {
        self.0[2]
    }
    pub fn paint(self, runs: &mut [TextRun]) {
        if self.0 == DEFAULTS {
            return;
        }
        for run in runs {
            if let Some(i) = DEFAULTS.iter().position(|&n| run.color == rgb(n).into()) {
                run.color = rgb(self.0[i]).into();
            } else if run.color == rgb(0xf2f2f2).into() && self.0[1] != FG {
                run.color = rgb(self.0[1]).into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ACCENT, Colours, FG, TextRun, chat, rgb};

    #[test]
    fn cached_markdown_and_live_controls_use_the_same_accent() {
        let mut theme = Colours::default();
        assert_eq!(theme.accent(), ACCENT);
        theme.0[2] = 0x709bdb;
        theme.0[3] = 0xabbcd0;
        let mut runs = [ACCENT, chat::CODE, FG].map(|colour| TextRun {
            color: rgb(colour).into(),
            ..Default::default()
        });
        theme.paint(&mut runs);
        assert_eq!(runs[0].color, rgb(theme.accent()).into());
        assert_eq!(runs[1].color, rgb(theme.0[3]).into());
        assert_eq!(runs[2].color, rgb(FG).into());
    }
}
