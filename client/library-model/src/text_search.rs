pub use book_model::BookTextMatch;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BookTextMatchPage {
    pub matches: Vec<BookTextMatch>,
    pub offset: usize,
    pub total: usize,
}
