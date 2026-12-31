// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! onerom - One ROM command-line interface

use clap::{CommandFactory, FromArgMatches};
#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

#[cfg(feature = "airfrog")]
mod airfrog;
mod args;
mod board;
mod board_view;
mod commissioning;
mod console;
mod control;
mod firmware;
mod hardware;
mod image;
mod inspect;
mod inspect_runtime;
mod lab;
mod monitor;
mod plugin;
mod program;
#[cfg(test)]
mod review;
mod save;
mod scan;
mod self_cmd;
mod signing_request;
#[cfg(test)]
mod test_board;
// Some of it is used only by the library's tests.
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../cli-lib/src/test_keys.rs"]
mod test_keys;
mod update;
mod utils;

use args::BoardCommands;
use args::Cli;
use args::CommandTrait;
use args::Commands;
use args::control::{
    ControlCommands, ControlLedCommands, ControlPokeCommands, ControlRgbCommands,
    ControlStandbyCommands,
};
use args::firmware::FirmwareCommands;
use args::hardware::HardwareCommands;
use args::image::ImageCommands;
use args::inspect::{InspectCommands, InspectPeekCommands};
use args::lab::LabCommands;
use args::monitor::MonitorCommands;
use args::self_cmd::SelfCommands;
use args::update::UpdateCommands;

use onerom_cli::Error;

#[tokio::main]
async fn main() {
    end_quietly_on_closed_pipe();
    match sub_main().await {
        Ok(()) => {}
        Err(Error::Reported) => std::process::exit(1),
        Err(e) => {
            eprintln!("{}", e.displayed());
            std::process::exit(1);
        }
    }
}

/// Ends the CLI quietly when the program reading its output exits early, for
/// example `head` in `onerom inspect slots | head`.
///
/// Rust starts a program with SIGPIPE ignored, so a write to the closed pipe
/// fails and `println!` panics. Unix gets the default SIGPIPE action back,
/// which ends the process on any write to the pipe, including one whose error
/// is returned rather than panicking. Windows doesn't have SIGPIPE, so a panic
/// hook ends the process there. The hook is installed on every platform, so
/// the code Windows runs is tested on Unix. macOS can also deliver SIGPIPE to
/// another thread after the failed write returns, and the hook then ends the
/// process first.
fn end_quietly_on_closed_pipe() {
    restore_sigpipe();
    exit_on_closed_pipe_panic();
}

#[cfg(unix)]
fn restore_sigpipe() {
    // SAFETY: SIG_DFL isn't a handler, so code doesn't run on the signal.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn restore_sigpipe() {}

fn exit_on_closed_pipe_panic() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info.payload_as_str().is_some_and(is_closed_pipe_panic) {
            std::process::exit(1);
        }
        default(info);
    }));
}

/// Whether `message` is std's `print!` or `eprint!` panic on a closed pipe.
/// The panic contains the error's text but not the error, so the OS error code
/// is parsed from the text.
fn is_closed_pipe_panic(message: &str) -> bool {
    message
        .strip_prefix("failed printing to stdout: ")
        .or_else(|| message.strip_prefix("failed printing to stderr: "))
        .and_then(|error| error.strip_suffix(')'))
        .and_then(|error| error.rsplit_once("(os error "))
        .and_then(|(_, code)| code.parse().ok())
        .is_some_and(|code| {
            std::io::Error::from_raw_os_error(code).kind() == std::io::ErrorKind::BrokenPipe
        })
}

async fn sub_main() -> Result<(), Error> {
    // We need to convoluted call into clap so we can change the binary name to
    // onerom.
    let mut cli = Cli::from_arg_matches(&Cli::command().bin_name("onerom").get_matches())
        .unwrap_or_else(|e: clap::Error| e.exit());
    cli.command.check_args().unwrap_or_else(|e| e.exit());
    cli.check_global_args().unwrap_or_else(|e| e.exit());
    let mut options = cli.try_into_options().await?;

    utils::init_logging(&options);

    debug!("One ROM CLI v{}", env!("CARGO_PKG_VERSION"));

    match &cli.command {
        Commands::Scan(args) => scan::cmd_scan(&options, args).await,
        Commands::Firmware(args) => match &args.command {
            FirmwareCommands::Build(args) => firmware::cmd_build(&options, args).await,
            FirmwareCommands::Inspect(args) => firmware::cmd_inspect(&options, args).await,
            FirmwareCommands::Releases(args) => firmware::cmd_releases(&options, args).await,
            FirmwareCommands::Download(args) => firmware::cmd_download(&options, args).await,
            FirmwareCommands::Chips(args) => firmware::cmd_chips(&options, args).await,
            FirmwareCommands::Program(args) => program::cmd_program(&mut options, args).await,
        },
        Commands::Plugin(args) => plugin::cmd_plugin(&options, args).await,
        Commands::Program(args) => program::cmd_program(&mut options, args).await,
        Commands::Save(args) => save::cmd_save(&options, args).await,
        Commands::Inspect(args) => match &args.command {
            InspectCommands::Info(args) => inspect::cmd_info(&options, args).await,
            InspectCommands::Telemetry(args) => inspect::cmd_telemetry(&options, args).await,
            InspectCommands::Slots(args) => inspect::cmd_slots(&options, args).await,
            InspectCommands::Runtime(args) => inspect_runtime::cmd_runtime(&options, args).await,
            InspectCommands::Gpio(args) => inspect::cmd_gpio(&options, args).await,
            InspectCommands::Led(args) => inspect::cmd_led(&options, args).await,
            InspectCommands::Rgb(args) => inspect::cmd_rgb(&options, args).await,
            InspectCommands::Header(args) => inspect::cmd_header(&options, args).await,
            InspectCommands::Socket(args) => inspect::cmd_socket(&options, args).await,
            InspectCommands::Otp(args) => inspect::cmd_otp(&options, args).await,
            InspectCommands::Peek(args) => match &args.command {
                InspectPeekCommands::Live(args) => inspect::cmd_peek_live(&options, args).await,
                InspectPeekCommands::Memory(args) => inspect::cmd_peek_memory(&options, args).await,
            },
        },
        Commands::Monitor(args) => match &args.command {
            MonitorCommands::Log(args) => monitor::cmd_log(&options, args).await,
        },
        Commands::Console(args) => console::cmd_console(&options, args).await,
        Commands::Control(args) => match &args.command {
            ControlCommands::Led(args) => match &args.command {
                ControlLedCommands::On(args) => control::cmd_led_on(&options, args).await,
                ControlLedCommands::Off(args) => control::cmd_led_off(&options, args).await,
                ControlLedCommands::Beacon(args) => control::cmd_led_beacon(&options, args).await,
                ControlLedCommands::Flame(args) => control::cmd_led_flame(&options, args).await,
                ControlLedCommands::Blink(args) => control::cmd_led_blink(&options, args).await,
            },
            ControlCommands::Rgb(args) => match &args.command {
                ControlRgbCommands::On(args) => control::cmd_rgb_on(&options, args).await,
                ControlRgbCommands::Off(args) => control::cmd_rgb_off(&options, args).await,
                ControlRgbCommands::Beacon(args) => control::cmd_rgb_beacon(&options, args).await,
                ControlRgbCommands::Flame(args) => control::cmd_rgb_flame(&options, args).await,
                ControlRgbCommands::Cycle(args) => control::cmd_rgb_cycle(&options, args).await,
                ControlRgbCommands::Breathe(args) => control::cmd_rgb_breathe(&options, args).await,
                ControlRgbCommands::Blink(args) => control::cmd_rgb_blink(&options, args).await,
            },
            ControlCommands::Standby(args) => match &args.command {
                ControlStandbyCommands::On(args) => control::cmd_standby_on(&options, args).await,
                ControlStandbyCommands::Off(args) => control::cmd_standby_off(&options, args).await,
            },
            ControlCommands::Reboot(args) => control::cmd_reboot(&options, args).await,
            ControlCommands::Reset(args) => control::cmd_reset(&options, args).await,
            ControlCommands::Select(args) => control::cmd_select(&options, args).await,
            ControlCommands::Pin(args) => control::cmd_pin(&options, args).await,
            ControlCommands::Poke(args) => match &args.command {
                ControlPokeCommands::Memory(args) => control::cmd_poke_memory(&options, args).await,
                ControlPokeCommands::Live(args) => control::cmd_poke_live(&options, args).await,
            },
            ControlCommands::Erase(args) => control::cmd_erase(&mut options, args).await,
        },
        Commands::Update(args) => match &args.command {
            UpdateCommands::Firmware(args) => update::cmd_firmware(&mut options, args).await,
            UpdateCommands::Slot(args) => update::cmd_slot(&mut options, args).await,
            UpdateCommands::AddSlot(args) => update::cmd_add_slot(&mut options, args).await,
            UpdateCommands::Plugin(args) => update::cmd_plugin(&mut options, args).await,
            UpdateCommands::BootSlot(args) => update::cmd_boot_slot(&mut options, args).await,
            UpdateCommands::Commit(args) => update::cmd_commit(&options, args).await,
        },
        Commands::Clone(args) => update::cmd_clone(&mut options, args).await,
        Commands::Lab(args) => match &args.command {
            LabCommands::Program(args) => lab::cmd_program(&mut options, args).await,
        },
        Commands::Hardware(args) => match &args.command {
            HardwareCommands::Commission(args) => {
                hardware::cmd_commission(&mut options, args).await
            }
            HardwareCommands::RequestSignature(args) => {
                hardware::cmd_request_signature(&mut options, args).await
            }
            HardwareCommands::Sign(args) => hardware::cmd_sign(&options, args).await,
            HardwareCommands::SetSize(args) => hardware::cmd_set_size(&mut options, args).await,
            HardwareCommands::Validate(args) => hardware::cmd_validate(&mut options, args).await,
        },
        Commands::Image(args) => match &args.command {
            ImageCommands::SwapBytes(args) => image::cmd_swap_bytes(&options, args).await,
            ImageCommands::Deinterleave(args) => image::cmd_deinterleave(&options, args).await,
            ImageCommands::Convert(args) => image::cmd_convert(&options, args).await,
        },
        Commands::Peek(args) => inspect::cmd_peek_live(&options, args).await,
        Commands::Poke(args) => control::cmd_poke_live(&options, args).await,
        Commands::Reboot(args) => control::cmd_reboot(&options, args).await,
        Commands::Chips(args) => firmware::cmd_chips(&options, args).await,
        Commands::Board(args) => match &args.command {
            BoardCommands::List(args) => board::cmd_list(&options, args).await,
            BoardCommands::Header(args) => board::cmd_header(&options, args).await,
            BoardCommands::Socket(args) => board::cmd_socket(&options, args).await,
        },
        #[cfg(feature = "airfrog")]
        Commands::Airfrog(args) => {
            let (host, password) = (cli.airfrog.clone(), cli.airfrog_password.clone());
            airfrog::cmd_airfrog(&mut options, args, host, password).await
        }
        Commands::SelfCmd(args) => match &args.command {
            SelfCommands::Check(args) => self_cmd::cmd_check(&options, args).await,
            SelfCommands::Download(args) => self_cmd::cmd_download(&options, args).await,
        },
    }
}

#[cfg(test)]
mod cli_assert {
    use super::*;

    /// Validate the whole clap command tree at test time.
    ///
    /// `debug_assert()` clones the command, propagates global arguments into
    /// every subcommand, and runs clap's internal uniqueness checks - catching
    /// misconfigurations such as a subcommand short option colliding with a
    /// global one (e.g. `--input`'s `-i` clashing with the global `--vid-pid`
    /// `-i`) that otherwise only surface as a panic when the offending
    /// subcommand is invoked. Keep this test so such collisions fail CI rather
    /// than reaching users.
    #[test]
    fn verify_cli() {
        Cli::command().debug_assert();
    }

    /// Walk every subcommand, deepest first, yielding `(path, command)`.
    fn walk(cmd: &clap::Command, path: &str, out: &mut Vec<(String, clap::Command)>) {
        for sub in cmd.get_subcommands() {
            let sub_path = if path.is_empty() {
                sub.get_name().to_string()
            } else {
                format!("{path} {}", sub.get_name())
            };
            walk(sub, &sub_path, out);
            out.push((sub_path, sub.clone()));
        }
    }

    fn all_subcommands() -> Vec<(String, clap::Command)> {
        let mut out = Vec::new();
        walk(&Cli::command(), "", &mut out);
        assert!(
            out.len() > 20,
            "command tree looks truncated: {}",
            out.len()
        );
        out
    }

    /// A short flag means one thing across the whole CLI.
    ///
    /// Not the same claim as [`verify_cli`], which only catches two options
    /// colliding on the *same* command. This catches `-b` meaning `--board` on
    /// one command and `--byte` on another: legal clap, but the user has to
    /// remember which is which. `-a` is the sole documented exception, covered
    /// by its own test below.
    #[test]
    fn a_short_flag_means_the_same_thing_everywhere() {
        const EXEMPT: &[char] = &['a'];
        let mut seen: std::collections::HashMap<char, (String, String)> =
            std::collections::HashMap::new();
        for (path, cmd) in all_subcommands() {
            for arg in cmd.get_arguments() {
                let (Some(short), Some(long)) = (arg.get_short(), arg.get_long()) else {
                    continue;
                };
                if EXEMPT.contains(&short) {
                    continue;
                }
                let entry = seen
                    .entry(short)
                    .or_insert_with(|| (long.to_string(), path.clone()));
                assert_eq!(
                    entry.0, long,
                    "-{short} is --{} on '{}' but --{long} on '{path}'",
                    entry.0, entry.1
                );
            }
        }
        // Guard against the loop silently matching nothing.
        assert_eq!(seen.get(&'b').map(|e| e.0.as_str()), Some("board"));
        assert_eq!(seen.get(&'o').map(|e| e.0.as_str()), Some("output"));
    }

    /// `-a` is the one letter carrying two meanings, and no command has both.
    ///
    /// `--address` and `--all` are each long-established on their own commands
    /// and never appear together, so the ambiguity is never presented to a
    /// user. This test fixes that as a deliberate exception rather than an
    /// oversight: adding `-a` to a third meaning, or to a command that already
    /// has the other, fails here.
    #[test]
    fn the_short_a_exception_stays_unambiguous() {
        let mut meanings = std::collections::BTreeSet::new();
        for (path, cmd) in all_subcommands() {
            let on_this_command: Vec<_> = cmd
                .get_arguments()
                .filter(|a| a.get_short() == Some('a'))
                .filter_map(|a| a.get_long())
                .collect();
            assert!(
                on_this_command.len() <= 1,
                "'{path}' gives -a to more than one option: {on_this_command:?}"
            );
            meanings.extend(on_this_command.into_iter().map(str::to_string));
        }
        assert_eq!(
            meanings,
            ["address", "all", "all-versions"]
                .iter()
                .map(|s| s.to_string())
                .collect::<std::collections::BTreeSet<_>>(),
        );
    }

    /// Every argument is `--name value`; the CLI has no positionals.
    ///
    /// `board header <board>` used to be the one exception, and its error
    /// message told the user to pass `--board` - advice the command could not
    /// take. Keep the rule mechanical so the next one cannot creep in.
    #[test]
    fn no_command_takes_a_positional_argument() {
        for (path, cmd) in all_subcommands() {
            let positionals: Vec<_> = cmd
                .get_positionals()
                .filter_map(|a| a.get_id().as_str().into())
                .collect();
            assert!(
                positionals.is_empty(),
                "'{path}' takes positional argument(s): {positionals:?}"
            );
        }
    }

    /// An option never lists its own long name as an alias.
    ///
    /// A self-alias renders in `--help` as `--turbo-boot [aliases:
    /// --turbo-boot]`, which reads as though the two spellings differ.
    #[test]
    fn no_option_aliases_itself() {
        for (path, cmd) in all_subcommands() {
            for arg in cmd.get_arguments() {
                let Some(long) = arg.get_long() else { continue };
                let aliases: Vec<_> = arg.get_visible_aliases().unwrap_or_default();
                assert!(
                    !aliases.contains(&long),
                    "'{path}' --{long} lists itself as an alias"
                );
            }
        }
    }

    /// A sample value for a placeholder a hint leaves to the user.
    ///
    /// Panics on one it does not know, so a new placeholder has to be given a
    /// value here rather than quietly skipping the line that uses it.
    fn sample_for(placeholder: &str) -> &'static str {
        match placeholder {
            "<CONFIG>" => "myconfig.json",
            "<BOARD>" => "fire-24-f",
            "<MS>" => "100",
            other => panic!("hint placeholder {other} has no sample value - add one here"),
        }
    }

    /// Parse one command line the way a user would type it.
    fn parses(command: &str) -> Result<(), clap::Error> {
        use clap::Parser;
        let words: Vec<&str> = command
            .split_whitespace()
            .map(|w| if w.starts_with('<') { sample_for(w) } else { w })
            .collect();
        Cli::try_parse_from(words).map(|_| ())
    }

    /// Every command line the CLI tells a user to run actually parses.
    ///
    /// The messages in `onerom_cli::hint` quote other commands' option names,
    /// and nothing about a string literal keeps that true. Renaming an option
    /// used to leave the CLI printing advice that no longer ran; now it fails
    /// here.
    #[test]
    fn every_hint_parses_as_a_command_line() {
        let pin = onerom_cli::pin::parse_pin("sel_c").expect("sel_c is a pin");
        #[cfg_attr(not(feature = "airfrog"), allow(unused_mut))]
        let mut built = vec![
            onerom_cli::hint::board_view("header"),
            onerom_cli::hint::board_view("socket"),
            onerom_cli::hint::firmware_releases("fire-32-b"),
            onerom_cli::hint::latch_pin_low(pin),
            onerom_cli::hint::force_pin_low(pin),
            onerom_cli::hint::select_slot_allowing(1, "--allow-mismatch"),
            onerom_cli::hint::select_slot_allowing(1, "--allow-overwrite"),
            onerom_cli::hint::program_firmware("firmware.bin"),
            onerom_cli::hint::lab_program("lab.bin"),
        ];
        #[cfg(feature = "airfrog")]
        built.push(onerom_cli::hint::airfrog_reboot_stopped("airfrog.local"));
        let all = onerom_cli::hint::ALL_HINTS
            .iter()
            .map(|h| h.to_string())
            .chain(built);

        let mut checked = 0;
        for hint in all {
            assert!(
                parses(&hint).is_ok(),
                "hint does not parse: {hint}\n  {:?}",
                parses(&hint).unwrap_err().to_string()
            );
            checked += 1;
        }
        assert!(checked >= 15, "only {checked} hints checked");

        // The check discriminates: a command line missing a required option is
        // rejected, so the assertions above are not passing vacuously.
        assert!(parses("onerom control pin --state low").is_err());
    }

    /// Every option documents itself, and names its value in one word.
    ///
    /// `--serial-override` shipped with a `//` comment where clap needs `///`,
    /// so it appeared in `--help` with no description at all, and with a
    /// `<NEW SERIAL>` value name that a space made read as two arguments.
    #[test]
    fn every_option_is_documented_with_a_single_word_value_name() {
        for (path, cmd) in all_subcommands() {
            for arg in cmd.get_arguments() {
                let Some(long) = arg.get_long() else { continue };
                assert!(
                    arg.get_help().is_some() || arg.get_long_help().is_some(),
                    "'{path}' --{long} has no help text"
                );
                for value_name in arg.get_value_names().unwrap_or_default() {
                    assert!(
                        !value_name.as_str().contains(' '),
                        "'{path}' --{long} value name '{value_name}' contains a space"
                    );
                }
            }
        }
    }

    /// Every command and `onerom` itself, with its path.
    fn every_command() -> Vec<(String, clap::Command)> {
        let mut commands = all_subcommands();
        commands.push(("onerom".to_string(), Cli::command()));
        commands
    }

    /// A list in help prints a bullet per line.
    ///
    /// clap joins the lines of a doc comment's paragraph into one unless the
    /// comment is verbatim, so a list prints as "Requirements: - one - two".
    #[test]
    fn no_help_runs_a_list_into_one_line() {
        for (path, mut cmd) in every_command() {
            let help = cmd.render_long_help().to_string();
            for line in help.lines() {
                assert!(
                    !line.contains(": - "),
                    "'{path}' prints a list as one line: {line}"
                );
            }
        }
    }

    /// clap drops the full stop from a summary it takes from a doc comment
    /// but not from a verbatim one. Every summary leaves it out so the
    /// command lists stay alike.
    #[test]
    fn no_summary_ends_with_a_full_stop() {
        for (path, cmd) in every_command() {
            if let Some(about) = cmd.get_about() {
                let about = about.to_string();
                assert!(!about.ends_with('.'), "'{path}': {about}");
            }
        }
    }
}

#[cfg(test)]
mod closed_pipe {
    use std::io::{Read, Write};
    use std::process::{Command, ExitStatus, Stdio};
    use std::time::{Duration, Instant};

    /// Environment variable holding a child's setup for
    /// [`print_until_the_pipe_closes`].
    const CHILD: &str = "ONEROM_CLOSED_PIPE_CHILD";

    /// Prints until its pipe closes, where run as a child by [`close_the_pipe`].
    ///
    /// - `main` ignores write errors, so only SIGPIPE ends it early.
    /// - `stdout` and `stderr` run with SIGPIPE ignored.
    #[test]
    fn print_until_the_pipe_closes() {
        let Ok(setup) = std::env::var(CHILD) else {
            return;
        };
        match setup.as_str() {
            "main" => {
                super::end_quietly_on_closed_pipe();
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(10) {
                    let _ = writeln!(std::io::stdout(), "One ROM");
                }
            }
            "stdout" => {
                super::exit_on_closed_pipe_panic();
                loop {
                    println!("One ROM");
                }
            }
            "stderr" => {
                super::exit_on_closed_pipe_panic();
                loop {
                    eprintln!("One ROM");
                }
            }
            _ => panic!("{CHILD}={setup}"),
        }
    }

    /// Runs [`print_until_the_pipe_closes`] as a child with `setup` and closes
    /// the pipe it prints to. Returns how the child ended and what it wrote to
    /// the other stream.
    fn close_the_pipe(setup: &str) -> (ExitStatus, String) {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "closed_pipe::print_until_the_pipe_closes",
                "--nocapture",
            ])
            .env(CHILD, setup)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout: Box<dyn Read> = Box::new(child.stdout.take().unwrap());
        let stderr: Box<dyn Read> = Box::new(child.stderr.take().unwrap());
        let (mut printed, mut other) = if setup == "stderr" {
            (stderr, stdout)
        } else {
            (stdout, stderr)
        };
        printed.read_exact(&mut [0; 64]).unwrap();
        drop(printed);
        let mut rest = String::new();
        other.read_to_string(&mut rest).unwrap();
        (child.wait().unwrap(), rest)
    }

    /// A child killed by SIGPIPE ended quietly. Without SIGPIPE it would exit
    /// with a status.
    #[cfg(unix)]
    #[test]
    fn a_closed_pipe_ends_the_cli_quietly() {
        use std::os::unix::process::ExitStatusExt;

        let (status, _) = close_the_pipe("main");
        assert_eq!(status.signal(), Some(libc::SIGPIPE), "{status:?}");
    }

    /// With SIGPIPE ignored, as on Windows, the panic hook ends the child
    /// quietly. A panic without the hook would print its message and exit with
    /// 101.
    #[test]
    fn a_closed_stdout_without_sigpipe_ends_the_cli_quietly() {
        let (status, stderr) = close_the_pipe("stdout");
        assert_eq!(status.code(), Some(1), "{status:?}");
        assert!(stderr.is_empty(), "{stderr}");
    }

    /// As above, for `eprintln!` on a closed stderr.
    #[test]
    fn a_closed_stderr_without_sigpipe_ends_the_cli_quietly() {
        let (status, _) = close_the_pipe("stderr");
        assert_eq!(status.code(), Some(1), "{status:?}");
    }
}
