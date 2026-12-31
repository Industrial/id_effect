//! The program shape most effect CLIs share: [`main_code`] (parse, help, usage error, run),
//! [`on_executor`] (the program on a fiber of the runtime's executor) and [`Failed`] (a
//! typed failure printed as its message rather than as `Debug`).

use std::fmt::{self, Debug, Display};
use std::process::ExitCode;

use id_effect::{Effect, HNil};

use crate::{RunMainConfig, run_main};

/// The exit code of a command line [`main_code`] could not parse: `2`, as `clap` exits on a
/// usage error.
pub const USAGE_EXIT: u8 = 2;

/// What a parsed command line asks for: run the program with these options, or print the
/// usage text and exit `0`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invocation<O> {
  /// Run the program with the parsed options.
  Run(O),
  /// Print the usage text on stdout and exit `0` (`--help`).
  Help,
}

/// Runs `eff` as a child fiber of the current one, on the runtime's executor, and re-raises
/// its outcome.
///
/// [`run_main`] polls the program's root fiber on the calling thread, outside the default
/// runtime's tokio context; an effect that needs that context (tokio sockets, processes,
/// timers created by a library, `tokio::spawn`) fails there. Run it as `on_executor(program)`
/// and it runs on an executor thread instead. The child is structured: when the root is
/// interrupted (Ctrl-C under `run_main`) the child is interrupted and awaited, so its
/// finalizers run before the process exits.
pub fn on_executor<A, E, R>(eff: Effect<A, E, R>) -> Effect<A, E, R>
where
  A: Send + 'static,
  E: Send + 'static,
  R: Send + Sync + 'static,
{
  eff.fork().widen().flat_map(|child| child.join())
}

/// A typed failure that prints as its message: both `Debug` and `Display` write the message
/// alone. [`run_main`] prints a typed failure with `Debug` (`error: {e:?}`); map the program's
/// error into `Failed` to print `error: <message>` instead of a struct or enum dump.
///
/// ```
/// use id_effect::{Effect, fail};
/// use id_effect_cli::Failed;
///
/// #[derive(Debug)]
/// struct NotFound(String);
/// impl std::fmt::Display for NotFound {
///   fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
///     write!(f, "{} not found", self.0)
///   }
/// }
///
/// let program: Effect<(), NotFound> = fail(NotFound("ada".into()));
/// // run_main prints `error: mytool: ada not found`, not `error: NotFound("ada")`.
/// let shown: Effect<(), Failed> = program.map_err(Failed::prefixed("mytool"));
/// # let _ = shown;
/// assert_eq!(format!("{:?}", Failed::new("plain")), "plain");
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Failed(Box<str>);

impl Failed {
  /// A failure with this message.
  pub fn new(message: impl Into<Box<str>>) -> Self {
    Self(message.into())
  }

  /// The mapping `|e| Failed::new(format!("{prefix}: {e}"))`, for `map_err` at the program
  /// edge (the prefix is usually the program's name).
  pub fn prefixed<E: Display>(
    prefix: impl Into<String>,
  ) -> impl Fn(E) -> Self + Clone + Send + Sync + 'static {
    let prefix = prefix.into();
    move |e| Self::new(format!("{prefix}: {e}"))
  }

  /// The message.
  pub fn message(&self) -> &str {
    &self.0
  }
}

impl Debug for Failed {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.0)
  }
}

impl Display for Failed {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.0)
  }
}

impl std::error::Error for Failed {}

/// The whole of a CLI's `main`: parses the process arguments (without the program name) with
/// `parse`, then
///
/// | `parse` gives | stdout / stderr | exit code |
/// |---|---|---|
/// | `Ok(Invocation::Help)` | `usage` on stdout | `0` |
/// | `Err(why)` | `error: {why}`, a blank line and `usage` on stderr | [`USAGE_EXIT`] (`2`) |
/// | `Ok(Invocation::Run(o))` | as [`run_main`] | as [`run_main`] (`0`, `1`, `101`, `130`) |
///
/// The program `program(o)` runs [`on_executor`] under [`run_main`] with the default
/// [`RunMainConfig`] (Ctrl-C interrupts it). Map its error into [`Failed`] to print a message
/// instead of `Debug`. [`main_code_with`] takes the arguments and the config explicitly.
///
/// ```no_run
/// use std::process::ExitCode;
///
/// use id_effect::{Effect, succeed};
/// use id_effect_cli::{Failed, Invocation, main_code};
///
/// const USAGE: &str = "usage: greet [--help] NAME";
///
/// fn parse(args: &[String]) -> Result<Invocation<String>, String> {
///   match args {
///     [h] if h == "--help" => Ok(Invocation::Help),
///     [name] => Ok(Invocation::Run(name.clone())),
///     _ => Err("expected one NAME".into()),
///   }
/// }
///
/// fn greet(name: String) -> Effect<(), Failed> {
///   succeed(()).map(move |()| println!("hello, {name}"))
/// }
///
/// fn main() -> ExitCode {
///   main_code(parse, greet, USAGE)
/// }
/// ```
pub fn main_code<O, A, E>(
  parse: impl FnOnce(&[String]) -> Result<Invocation<O>, String>,
  program: impl FnOnce(O) -> Effect<A, E, HNil>,
  usage: &str,
) -> ExitCode
where
  A: Send + 'static,
  E: Debug + Send + 'static,
{
  let args: Vec<String> = std::env::args().skip(1).collect();
  main_code_with(&args, parse, program, usage, RunMainConfig::default())
}

/// [`main_code`] for the given arguments (without the program name) and [`RunMainConfig`].
pub fn main_code_with<O, A, E>(
  args: &[String],
  parse: impl FnOnce(&[String]) -> Result<Invocation<O>, String>,
  program: impl FnOnce(O) -> Effect<A, E, HNil>,
  usage: &str,
  config: RunMainConfig,
) -> ExitCode
where
  A: Send + 'static,
  E: Debug + Send + 'static,
{
  match parse(args) {
    Ok(Invocation::Help) => {
      println!("{usage}");
      ExitCode::SUCCESS
    }
    Err(why) => {
      eprintln!("error: {why}\n\n{usage}");
      ExitCode::from(USAGE_EXIT)
    }
    Ok(Invocation::Run(o)) => run_main(on_executor(program(o)), HNil, config),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::Arc;
  use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
  use std::time::Duration;

  use id_effect::{Exit, Never, TestExecutor, die, fail, sleep, succeed, sync};

  fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_string()).collect()
  }

  fn parse(args: &[String]) -> Result<Invocation<String>, String> {
    match args {
      [h] if h == "--help" => Ok(Invocation::Help),
      [o] => Ok(Invocation::Run(o.clone())),
      _ => Err("expected one argument".into()),
    }
  }

  mod main_code_with {
    use super::*;

    fn code(a: &[&str], ran: &Arc<AtomicUsize>) -> ExitCode {
      let ran = Arc::clone(ran);
      main_code_with(
        &args(a),
        parse,
        move |o: String| -> Effect<(), Failed> {
          ran.fetch_add(1, Ordering::SeqCst);
          match o.as_str() {
            "ok" => succeed(()),
            "bug" => die("bug"),
            _ => fail(Failed::new(format!("bad {o}"))),
          }
        },
        "usage: t ARG",
        RunMainConfig::minimal().ctrl_c(false),
      )
    }

    #[test]
    fn help_prints_usage_and_succeeds_without_running_the_program() {
      let ran = Arc::new(AtomicUsize::new(0));
      assert_eq!(code(&["--help"], &ran), ExitCode::SUCCESS);
      assert_eq!(ran.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_parse_error_exits_2_without_running_the_program() {
      let ran = Arc::new(AtomicUsize::new(0));
      assert_eq!(code(&[], &ran), ExitCode::from(USAGE_EXIT));
      assert_eq!(code(&["a", "b"], &ran), ExitCode::from(2));
      assert_eq!(ran.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn run_maps_the_programs_exit_as_run_main_does() {
      let ran = Arc::new(AtomicUsize::new(0));
      assert_eq!(code(&["ok"], &ran), ExitCode::SUCCESS);
      assert_eq!(code(&["nope"], &ran), ExitCode::from(1));
      assert_eq!(code(&["bug"], &ran), ExitCode::from(101));
      assert_eq!(ran.load(Ordering::SeqCst), 3);
    }
  }

  mod on_executor {
    use super::*;

    #[test]
    fn runs_the_program_inside_the_runtimes_tokio_context() {
      let eff: Effect<(), &str> =
        on_executor(sync(|| tokio::runtime::Handle::try_current().is_ok())).flat_map(|inside| {
          if inside {
            succeed(())
          } else {
            fail("outside the tokio context")
          }
        });
      assert_eq!(
        run_main(eff, HNil, RunMainConfig::minimal().ctrl_c(false)),
        ExitCode::SUCCESS
      );
    }

    #[test]
    fn re_raises_the_childs_outcome() {
      let ok: Effect<u8, &str> = on_executor(succeed(7));
      let exec = TestExecutor::new();
      let h = ok.fork_root(Arc::new(exec.clone()));
      exec.run_until_stalled();
      assert_eq!(ready_exit(h), Exit::succeed(7));

      let bad: Effect<u8, &str> = on_executor(fail("no"));
      let h = bad.fork_root(Arc::new(exec.clone()));
      exec.run_until_stalled();
      assert_eq!(ready_exit(h), Exit::fail("no"));
    }

    #[test]
    fn interrupting_the_parent_interrupts_the_child_and_runs_its_finalizers() {
      let finalized = Arc::new(AtomicBool::new(false));
      let f = Arc::clone(&finalized);
      let child: Effect<(), Never> =
        sleep(Duration::from_secs(3600)).ensuring(sync(move || f.store(true, Ordering::SeqCst)));
      let exec = TestExecutor::new();
      let h = on_executor(child).fork_root(Arc::new(exec.clone()));
      exec.run_until_stalled();
      assert!(!h.is_done());
      h.interrupt_now();
      exec.run_until_stalled();
      assert!(h.is_done());
      assert!(finalized.load(Ordering::SeqCst));
    }

    /// The exit of a finished fiber.
    fn ready_exit<A: Send + 'static, E: Send + 'static>(
      h: id_effect::FiberHandle<A, E>,
    ) -> Exit<A, E> {
      use std::future::Future;
      use std::task::{Context, Poll, Waker};
      let mut fut = std::pin::pin!(h.join_future());
      match fut.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(e) => e,
        Poll::Pending => panic!("fiber not done"),
      }
    }
  }

  mod failed {
    use super::*;

    #[test]
    fn debug_and_display_are_the_message() {
      let f = Failed::new("tool: it broke");
      assert_eq!(format!("{f:?}"), "tool: it broke");
      assert_eq!(f.to_string(), "tool: it broke");
      assert_eq!(f.message(), "tool: it broke");
    }

    #[test]
    fn prefixed_formats_the_error_with_display() {
      let to_failed = Failed::prefixed("vtool");
      assert_eq!(to_failed("gone"), Failed::new("vtool: gone"));
      let eff: Effect<(), Failed> = fail::<(), u16, HNil>(404).map_err(Failed::prefixed("get"));
      assert_eq!(eff.block_on(), Exit::fail(Failed::new("get: 404")));
    }
  }
}
