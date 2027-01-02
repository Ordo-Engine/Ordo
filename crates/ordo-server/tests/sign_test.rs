//! `ordo-sign` and `ordo-verify` on the two kinds of `.ordo` files: compiled
//! rulesets are signed as before, rule text is refused with the way out.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ordo_core::prelude::{CompiledRuleSet, RuleSet, RuleSetCompiler, Step, TerminalResult};
use ordo_core::signature::RuleSigner;

const TEXT: &str = "ruleset \"r\" {\n  start = a\n}\nresult a {\n  code = \"A\"\n}\n";

fn run(program: &str, key: &Path, input: &Path) -> Output {
    let args = [Path::new("--key"), key, Path::new("--input"), input];
    Command::new(program).args(args).output().unwrap()
}

#[test]
fn compiled_files_are_signed_and_rule_text_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| -> PathBuf { dir.path().join(name) };
    let (public_key, private_key) = RuleSigner::generate_keypair();
    std::fs::write(file("public"), public_key).unwrap();
    std::fs::write(file("private"), private_key).unwrap();
    let sign = |input: &Path| run(env!("CARGO_BIN_EXE_ordo-sign"), &file("private"), input);
    let verify = |input: &Path| run(env!("CARGO_BIN_EXE_ordo-verify"), &file("public"), input);

    let mut ruleset = RuleSet::new("r", "a");
    ruleset.add_step(Step::terminal("a", "A", TerminalResult::new("A")));
    let compiled = RuleSetCompiler::compile(&ruleset).unwrap();
    compiled.save_to_file(file("rule.ordo")).unwrap();
    assert!(
        !verify(&file("rule.ordo")).status.success(),
        "not signed yet"
    );
    assert!(sign(&file("rule.ordo")).status.success());
    assert!(verify(&file("rule.signed.ordo")).status.success());
    let signed = CompiledRuleSet::load_from_file(file("rule.signed.ordo")).unwrap();
    assert!(signed.signature.is_some());

    // One changed byte of the content
    let mut bytes = std::fs::read(file("rule.signed.ordo")).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(file("changed.ordo"), bytes).unwrap();
    assert!(!verify(&file("changed.ordo")).status.success());

    std::fs::write(file("text.ordo"), TEXT).unwrap();
    for refused in [sign(&file("text.ordo")), verify(&file("text.ordo"))] {
        let message = String::from_utf8_lossy(&refused.stderr).into_owned();
        assert!(!refused.status.success());
        assert!(message.contains("cannot hold a signature"), "{message}");
    }
    assert!(!file("text.signed.ordo").exists());
}
