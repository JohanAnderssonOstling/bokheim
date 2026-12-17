//! Work identity lookup does not assert an edition or ISBN.
use crate::IdentityStatus;
use serde::{Deserialize, Serialize};

pub const MAX_WORK_QUERIES: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkLookupRequest {
    pub queries: Vec<WorkIdentityQuery>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkIdentityQuery {
    pub query_id: String,
    pub title: String,
    pub authors: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkLookupResponse {
    pub results: Vec<WorkIdentityResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkIdentityResult {
    pub query_id: String,
    pub status: IdentityStatus,
    pub matched: Option<WorkIdentityMatch>,
    pub candidates: Vec<WorkIdentityMatch>,
    pub candidates_truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkIdentityMatch {
    pub open_library_work_id: String,
    pub title: String,
    pub authors: Vec<String>,
}
