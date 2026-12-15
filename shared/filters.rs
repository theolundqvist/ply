#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum FilterAction {
    List,
    Save(String, String),
    Rename(String, String),
    Delete(String),
    Use(String),
    Apply(String),
    Clear,
}
