//! Opt-in CPU frame spans in Chrome Trace JSON format for Perfetto.

use crate::ui::FlightRecord;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::time::Instant;

pub(crate) type Marks = [Option<u64>; 4];
pub(crate) struct Trace {
    start: Instant,
    frames: VecDeque<Span>,
    pub(crate) next_wake: Option<&'static str>,
}
struct Span {
    start_us: u64,
    wake: &'static str,
    frame: FlightRecord,
    marks: Marks,
}

impl Trace {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            start: Instant::now(),
            frames: VecDeque::with_capacity(capacity),
            next_wake: None,
        }
    }
    pub(crate) fn push(
        &mut self,
        started: Instant,
        frame: FlightRecord,
        marks: Marks,
        limit: usize,
    ) {
        if self.frames.len() == limit {
            self.frames.pop_front();
        }
        self.frames.push_back(Span {
            start_us: started.duration_since(self.start).as_micros() as u64,
            wake: self.next_wake.take().unwrap_or("host"),
            frame,
            marks,
        });
    }
    pub(crate) fn write(&self, mut out: impl Write) -> io::Result<()> {
        out.write_all(b"{\"traceEvents\":[")?;
        let (pid, mut sep) = (std::process::id(), "");
        for span in &self.frames {
            let (f, [layout, scene, draw, drawn]) = (span.frame, span.marks);
            for (name, start, end) in [
                ("Frame", Some(0), f.duration_us),
                ("Layout + damage", layout, scene.unwrap_or(f.duration_us)),
                ("Scene + batching", scene, draw.unwrap_or(f.duration_us)),
                ("Device draw (CPU)", draw, drawn.unwrap_or(f.duration_us)),
            ] {
                if let Some(start) = start {
                    write!(
                        out,
                        r#"{sep}{{"name":"{name}","cat":"IRUI","ph":"X","pid":{pid},"tid":1,"ts":{},"dur":{},"args":{{"frame":{},"skipped":{},"nodes":{},"damage_rects":{}"#,
                        span.start_us + start,
                        end - start,
                        f.frame,
                        f.skipped,
                        f.nodes,
                        f.damage_rects
                    )?;
                    if name == "Frame" {
                        write!(
                            out,
                            r#","wake":"{}","layout_ran":{},"paint_ran":{}"#,
                            span.wake,
                            layout.is_some(),
                            draw.is_some()
                        )?;
                    }
                    out.write_all(b"}}")?;
                    sep = ",";
                }
            }
        }
        out.write_all(b"]}\n")
    }
}
