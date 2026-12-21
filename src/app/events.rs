use crossterm::event::Event as TermEvent;

use crate::network::NetworkEvent;

pub enum AppEvent {
    Terminal(TermEvent),
    Network(NetworkEvent),
    Tick,
}
