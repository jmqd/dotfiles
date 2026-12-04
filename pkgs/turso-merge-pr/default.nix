# scripts/merge-pr.py from the Turso repository, installed as
# turso_merge_pr. The script resolves the target repository from the
# working directory, so it works in any GitHub checkout. It reads
# .github.json and .github/pull_request_template.md from the working
# directory too. Bump the `turso` flake input to update it.
{
  lib,
  stdenvNoCC,
  makeWrapper,
  python3,
  gh,
  git,
  turso,
}:
stdenvNoCC.mkDerivation {
  pname = "turso-merge-pr";
  version = "0-unstable-${lib.substring 0 8 turso.lastModifiedDate}";

  src = "${turso}/scripts/merge-pr.py";
  dontUnpack = true;

  nativeBuildInputs = [ makeWrapper ];

  installPhase = ''
    runHook preInstall
    # A copy keeps the whole Turso source tree out of the runtime closure.
    install -Dm644 $src $out/libexec/merge-pr.py
    # NamedTemporaryFile(delete_on_close=...) needs Python 3.12 or newer.
    makeWrapper ${lib.getExe python3} $out/bin/turso_merge_pr \
      --add-flags $out/libexec/merge-pr.py \
      --prefix PATH : ${
        lib.makeBinPath [
          gh
          git
        ]
      }
    runHook postInstall
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    $out/bin/turso_merge_pr --help >/dev/null
    runHook postInstallCheck
  '';

  meta = {
    description = "Merge a GitHub pull request with a descriptive merge commit";
    homepage = "https://github.com/tursodatabase/turso/blob/main/scripts/merge-pr.py";
    license = lib.licenses.mit;
    mainProgram = "turso_merge_pr";
    platforms = lib.platforms.unix;
  };
}
