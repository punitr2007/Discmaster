# Contributing to DiscMaster

[Build from source](README.md#build-from-source) explains what you need to install.

## Before you open a pull request

```bash
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Do not run `cargo fmt` on the whole project yet. The code is not formatted with it, so your change would get lost among hundreds of others.

You do not need a CD drive: the tests use a virtual one. [Testing without a drive](README.md#testing-without-a-drive) shows how to try the app with it.

## Checks

GitHub builds, tests and packages every pull request on Linux and Windows. It can be merged when the checks `Linux` and `Windows` are green. This takes about ten minutes. If this is your first contribution, a maintainer has to start the checks.

The finished programs are attached to the run as `DiscMaster-linux` and `DiscMaster-windows` for seven days.

If you change the Windows package, you can also test it on your PC after building it:

```bash
pwsh -File packaging/smoke_windows.ps1
```

It installs and removes DiscMaster, so it refuses to run if DiscMaster is already installed.

## Changes to disc reading

A virtual drive cannot show how real drives behave. Please say in the pull request which system, drive and disc you tested with, or that you had none.

## Bug reports

Please include your system, the kind of disc, and the log from **Advanced tools**. Remove private file and disc names first.
