use std::{
    fmt::Display,
    io::{self, Read, Write},
    time::{Duration, Instant},
};

pub(super) struct Progress<'a> {
    output: Option<&'a mut dyn Write>,
    terminal: bool,
}

impl<'a> Progress<'a> {
    pub(super) fn new(output: &'a mut dyn Write, terminal: bool, json: bool) -> Self {
        Self {
            output: (!json).then_some(output),
            terminal,
        }
    }

    // Reporting is best effort. A closed log pipe must not interrupt an upgrade.
    pub(super) fn step(&mut self, message: impl Display) {
        if let Some(output) = &mut self.output {
            let _ = writeln!(output, "{message}");
            let _ = output.flush();
        }
    }

    pub(super) fn read_archive(
        &mut self,
        body: &mut impl Read,
        total: Option<u64>,
        bytes: &mut Vec<u8>,
    ) -> io::Result<()> {
        let Some(output) = self.output.as_deref_mut() else {
            body.read_to_end(bytes)?;
            return Ok(());
        };
        let interval = if self.terminal {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(1)
        };
        let mut last: Option<(usize, Instant)> = None;
        let mut buffer = [0; 8192];
        let result = loop {
            let size = match body.read(&mut buffer) {
                Ok(0) => break Ok(()),
                Ok(size) => size,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => break Err(err),
            };
            bytes.extend_from_slice(&buffer[..size]);
            if last.is_none_or(|(_, time)| time.elapsed() >= interval) {
                draw(output, self.terminal, bytes.len() as u64, total);
                last = Some((bytes.len(), Instant::now()));
            }
        };
        if result.is_ok() && last.map(|(size, _)| size) != Some(bytes.len()) {
            draw(output, self.terminal, bytes.len() as u64, total);
        }
        if self.terminal && (last.is_some() || result.is_ok()) {
            let _ = writeln!(output);
            let _ = output.flush();
        }
        result
    }
}

fn draw(output: &mut dyn Write, terminal: bool, received: u64, total: Option<u64>) {
    if terminal {
        let _ = write!(output, "\r");
    }
    if let Some(total) = total.filter(|&len| len > 0) {
        let percent = (received * 100 / total).min(100);
        if terminal {
            let filled = usize::try_from(percent / 5).expect("at most 20 columns");
            let _ = write!(output, "[{:<20}] ", "=".repeat(filled));
        }
        let _ = write!(output, "{percent:>3}%  {received}/{total} bytes");
    } else {
        let _ = write!(output, "{received} bytes");
    }
    if !terminal {
        let _ = writeln!(output);
    }
    let _ = output.flush();
}
