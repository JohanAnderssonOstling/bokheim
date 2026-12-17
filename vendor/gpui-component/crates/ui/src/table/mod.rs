use gpui::App;

mod column;
mod data_table;
mod delegate;
mod loading;
mod state;
mod table;

pub use crate::actions::{Cancel, SelectDown, SelectPageDown, SelectPageUp, SelectUp};
pub use column::*;
pub use data_table::*;
pub use delegate::*;
pub use state::*;
pub use table::*;

pub(crate) fn init(cx: &mut App) {
    data_table::init(cx);
}
