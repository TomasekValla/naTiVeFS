//! Upload orchestration (UI independent): chunk planning, retries with
//! back-pressure, resume, statistics and the engine that runs them.

pub mod backoff;
pub mod clock;
pub mod engine;
pub mod file;
pub mod plan;
pub mod resume;
pub mod run;
pub mod stats;

pub use engine::{clean_batch_name, protected_limit_message, Event, FileResult, Outcome, RunReport, UploadRequest, Uploader, BATCH_NAME_MAX, PROTECTED_MAX_FILES};
pub use file::{inspect, walk_folder, AiLevel, Rejected, UploadFile};
pub use plan::{ChunkMode, ChunkPlan};
pub use resume::{ResumeRecord, ResumeStore};
pub use clock::{elapsed_text, left_text, short_size, BatchClock, ClockView};
pub use run::{Control, Phase, Run, RunStatus, Snapshot};
pub use stats::{HistoryStore, StatsReport};

#[cfg(test)]
mod tests;
