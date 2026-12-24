//! The example's binary, started as a user starts it: it offers the guest modules it is given in
//! `RWEB_GUEST_MODULE`, or finds built beside it, and without the module of every page it does not
//! start and names the commands that build the ones it lacks, and those only. With a page in two of
//! them it does not start either, and names the command of each, since either can be out of date.

// The guest modules; the rest serves the client tests.
#[allow(dead_code)]
mod support;

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use rweb_example_orders::{GUESTS, GuestCrate};
use rweb_runtime::guest::ModuleHash;

const ORDERS: GuestCrate = GUESTS[0];
const FULFILLMENT: GuestCrate = GUESTS[1];

/// A build's target directory in small: the example's binary in it, and the guest modules that
/// were built. Removed when dropped.
struct Target(PathBuf);

impl Target {
    /// With the modules of `built`, where the build tool writes them.
    fn with(built: &[GuestCrate]) -> Target {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // On the disk of the binary, which is linked there.
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "orders-serve-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let target = Target(dir);
        let _ = std::fs::remove_dir_all(&target.0);
        std::fs::create_dir_all(target.0.join("debug")).unwrap();
        std::fs::hard_link(env!("CARGO_BIN_EXE_rweb-example-orders"), target.binary()).unwrap();
        std::fs::create_dir_all(target.module(&ORDERS).parent().unwrap()).unwrap();
        for guest in built {
            std::fs::write(target.module(guest), support::module_of(guest.routes[0])).unwrap();
        }
        target
    }

    fn binary(&self) -> PathBuf {
        let name = format!("rweb-example-orders{}", std::env::consts::EXE_SUFFIX);
        self.0.join("debug").join(name)
    }

    /// Where the module of `guest` is, when it was built.
    fn module(&self, guest: &GuestCrate) -> PathBuf {
        let guests = self.0.join("wasm32-unknown-unknown/guest");
        guests.join(guest.file_name())
    }

    /// The binary, to be started on a free port with `RWEB_GUEST_MODULE` as given.
    fn command(&self, modules: Option<OsString>) -> Command {
        let mut command = Command::new(self.binary());
        command
            .env("RWEB_ADDR", "127.0.0.1:0")
            .env_remove("RWEB_SHELL_DIR")
            .env_remove("RWEB_SERVER_DRIVEN")
            .env_remove("RWEB_GUEST_MODULE")
            .envs(modules.map(|m| ("RWEB_GUEST_MODULE", m)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What it says until it serves, or, on its standard error, why it does not. Stopped then.
fn start(mut command: Command) -> Result<String, String> {
    let mut child = command.spawn().unwrap();
    let mut said = String::new();
    let mut serves = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        said += &line;
        said.push('\n');
        serves = line.starts_with("serving the orders example on http://127.0.0.1:");
        if serves {
            break;
        }
    }
    let _ = child.kill();
    let mut why = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut why)
        .unwrap();
    let status = child.wait().unwrap();
    if serves {
        return Ok(said);
    }
    assert_eq!(status.code(), Some(1), "{said}{why}");
    Err(why)
}

/// The line that says the module of `guest` in `file` is offered.
fn offers(guest: &GuestCrate, file: &Path) -> String {
    let module = support::module_of(guest.routes[0]);
    format!(
        "offering {} as guest pages: module {} ({} bytes, from {})\n",
        guest.routes.join(", "),
        ModuleHash::of(&module),
        module.len(),
        file.display()
    )
}

/// The guest crates whose modules `text` has the command to build.
fn commands_in(text: &str) -> Vec<GuestCrate> {
    let named = |g: &GuestCrate| text.contains(&format!("`{}`", g.build_command()));
    GUESTS.into_iter().filter(named).collect()
}

fn packages(guests: &[GuestCrate]) -> Vec<&str> {
    guests.iter().map(|g| g.package).collect()
}

#[test]
fn it_offers_the_modules_built_beside_it() {
    let target = Target::with(&GUESTS);
    let said = start(target.command(None)).unwrap();
    for guest in &GUESTS {
        assert!(
            said.contains(&offers(guest, &target.module(guest))),
            "{said}"
        );
    }
}

#[test]
fn it_offers_the_modules_its_environment_lists_and_no_other() {
    let elsewhere = Target::with(&GUESTS);
    // Of those built beside it, none is asked for.
    let target = Target::with(&GUESTS);
    let files = GUESTS.map(|g| elsewhere.module(&g));
    let listed = std::env::join_paths(&files).unwrap();
    let said = start(target.command(Some(listed))).unwrap();
    for (guest, file) in GUESTS.iter().zip(&files) {
        assert!(said.contains(&offers(guest, file)), "{said}");
    }
    assert_eq!(said.matches("offering ").count(), 2, "{said}");
}

#[test]
fn without_a_module_it_does_not_start_and_names_the_command_that_builds_that_one() {
    for (built, missing) in [
        (&[ORDERS][..], &[FULFILLMENT][..]),
        (&[FULFILLMENT], &[ORDERS]),
        (&[], &GUESTS),
    ] {
        let target = Target::with(built);
        let why = start(target.command(None)).unwrap_err();
        assert_eq!(packages(&commands_in(&why)), packages(missing), "{why}");
        for guest in missing {
            assert!(why.contains(&guest.routes.join(", ")), "{why}");
        }
        for route in built.iter().flat_map(|g| g.routes) {
            assert!(!why.contains(route), "{route} has its module: {why}");
        }
    }
    // Told to take none, it takes none of those beside it.
    let target = Target::with(&GUESTS);
    let why = start(target.command(Some(OsString::new()))).unwrap_err();
    assert_eq!(packages(&commands_in(&why)), packages(&GUESTS), "{why}");
}

#[test]
fn a_module_it_cannot_take_is_named_with_the_command_that_builds_it() {
    let target = Target::with(&GUESTS);
    let file = target.module(&FULFILLMENT);
    std::fs::write(&file, b"not a module").unwrap();
    let why = start(target.command(None)).unwrap_err();
    assert!(why.contains(&file.display().to_string()), "{why}");
    assert_eq!(packages(&commands_in(&why)), [FULFILLMENT.package], "{why}");
}

#[test]
fn a_module_of_other_source_is_named_with_the_command_that_builds_it() {
    use rweb_view::guest::section::{Description, NAME, find};
    let target = Target::with(&GUESTS);
    // The module says that it belongs to another build of the app: its identity, changed where it
    // stands.
    let mut module = support::module_of(FULFILLMENT.routes[0]);
    let description = Description::decode(find(&module).unwrap().unwrap()).unwrap();
    let build = description.build.unwrap();
    let section = module
        .windows(NAME.len())
        .rposition(|w| w == NAME.as_bytes())
        .unwrap();
    let at = module[section..]
        .windows(build.len())
        .position(|w| w == build)
        .unwrap();
    module[section + at] ^= 0xFF;
    std::fs::write(target.module(&FULFILLMENT), module).unwrap();
    let why = start(target.command(None)).unwrap_err();
    assert!(why.contains("was built from other source"), "{why}");
    assert_eq!(packages(&commands_in(&why)), [FULFILLMENT.package], "{why}");
}

/// The smallest module of this build of the app that says it has the pages at `routes`: a
/// WebAssembly binary with its self-description alone, which is all a server reads.
fn describing(routes: &[&str]) -> Vec<u8> {
    use rweb_view::guest::section::{Description, NAME};
    let pages = rweb_example_orders::manifest();
    let payload = Description {
        contract: rweb_view::guest::CONTRACT,
        level: Some(rweb_view::vocab::LEVEL),
        routes: routes.iter().map(|r| (*r).to_owned()).collect(),
        build: pages
            .pages()
            .iter()
            .find_map(|p| p.build)
            .map(|b| b.as_bytes().to_vec()),
    }
    .encode();
    // The preamble, then a custom section: its length, in groups of seven bits, and its name's,
    // then its name.
    let mut module = b"\0asm\x01\0\0\0\0".to_vec();
    let mut left = 1 + NAME.len() + payload.len();
    while left > 0x7F {
        module.push((left & 0x7F) as u8 | 0x80);
        left >>= 7;
    }
    module.push(left as u8);
    module.push(NAME.len() as u8);
    module.extend_from_slice(NAME.as_bytes());
    module.extend_from_slice(&payload);
    module
}

#[test]
fn for_a_page_in_two_modules_it_names_the_command_of_each() {
    // A page moved to the other crate, and only that crate was built since: the module that is out
    // of date is that of the crate that has the page no more.
    for (moved, stale) in [("/archive", &ORDERS), ("/orders/{id}/about", &FULFILLMENT)] {
        let target = Target::with(&[]);
        for guest in &GUESTS {
            let mut routes = guest.routes.to_vec();
            if guest.package == stale.package {
                routes.push(moved);
            }
            std::fs::write(target.module(guest), describing(&routes)).unwrap();
        }
        let why = start(target.command(None)).unwrap_err();
        assert!(why.contains("more than one of the guest modules"), "{why}");
        assert!(why.contains(moved), "{why}");
        let named = commands_in(&why);
        assert_eq!(packages(&named), packages(&GUESTS), "{moved}: {why}");
    }
}

#[test]
fn a_module_listed_twice_does_not_start_and_its_pages_are_named() {
    let target = Target::with(&GUESTS);
    let files = [&ORDERS, &FULFILLMENT, &ORDERS].map(|g| target.module(g));
    let listed = std::env::join_paths(&files).unwrap();
    let why = start(target.command(Some(listed))).unwrap_err();
    // The pages that are there twice, each with the module that has them, twice.
    let hash = ModuleHash::of(&support::module_of(ORDERS.routes[0]));
    let found: Vec<String> = ORDERS
        .routes
        .iter()
        .map(|route| format!("`{route}` ({hash}, {hash})"))
        .collect();
    let (said, _) = why.split_once('\n').unwrap();
    for page in &found {
        assert!(said.contains(page), "{page}: {why}");
    }
    for route in FULFILLMENT.routes {
        assert!(!said.contains(route), "{route} is there once: {why}");
    }
    assert!(said.contains("give the server each module once"), "{why}");
    // The commands are those of any page in two modules: it does not look at which two they are.
    assert_eq!(packages(&commands_in(&why)), packages(&GUESTS), "{why}");
}

#[test]
fn driving_its_pages_itself_it_needs_no_module() {
    let target = Target::with(&[]);
    let mut command = target.command(None);
    command.env("RWEB_SERVER_DRIVEN", "1");
    let said = start(command).unwrap();
    for route in GUESTS.iter().flat_map(|g| g.routes) {
        assert!(said.contains(route), "{said}");
    }
    assert!(!said.contains("offering "), "{said}");
}
