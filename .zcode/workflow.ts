export type Phase = "implement" | "audit" | "gate" | "join";

export const workflow = {
  repo: "SuperNSH/microphone",
  areas: [
    "goals",
    "parity",
    "parity-rn",
    "core",
    "apple",
    "android",
    "windows",
    "linux",
    "web",
    "nsh-surface",
    "ts-package",
    "rust-tests",
    "ts-tests",
    "ci-meta",
  ],
  perAreaPhases: ["implement", "audit", "gate"] as Phase[],
  joinPhases: ["join"] as Phase[],
  localGates: [
    "rustfmt --check (area-scoped)",
    "cargo fmt --all -- --check (join)",
    "YAML load of .github/workflows/ci.yml",
  ],
  ciGates: [
    "cargo fmt --all -- --check",
    "cargo clippy -p nsh-microphone --all-targets -- -D warnings (host matrix and cross targets)",
    "cargo test -p nsh-microphone --all-targets",
    "packages/nsh-microphone: nsh check; nsh build with no warnings; nsh test",
  ],
};
