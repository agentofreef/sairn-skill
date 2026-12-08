mod commands;
mod login;
mod output;
mod transport;

use output::{Error, Style};
use std::{env, io, process::ExitCode};

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let mut style = Style::from_args(&arguments);
    let result = arguments
        .into_iter()
        .map(|argument| {
            argument
                .into_string()
                .map_err(|_| Error::usage("Arguments must be UTF-8."))
        })
        .collect::<output::Result<Vec<_>>>()
        .and_then(|arguments| commands::run(&arguments, &mut style))
        .and_then(|reply| reply.write(style, io::stdout().lock()));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error.write(style, io::stderr().lock());
            ExitCode::from(error.exit)
        }
    }
}
