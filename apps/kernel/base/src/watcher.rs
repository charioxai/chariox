//! Watchers: scripts the kernel supervises as notification sources of their owner. The agent
//! writes the script; the kernel runs it, keeps its memory and gives its events no meaning.
pub mod contract;
pub mod run;
#[cfg(test)]
mod tests;
