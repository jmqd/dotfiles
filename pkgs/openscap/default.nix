{
  fetchpatch,
  lib,
  openscap,
}:
openscap.overrideAttrs (old: {
  # SWIG 4.5 dropped the Python 2 C API aliases that the 1.4.2 bindings use.
  # The assertion flags this override for removal at the next release.
  patches =
    assert lib.assertMsg (
      old.version == "1.4.2"
    ) "pkgs/openscap: ${old.version} should include the SWIG 4.5 fix; remove this override";
    (old.patches or [ ])
    ++ [
      (fetchpatch {
        name = "swig-4.5-python-api.patch";
        url = "https://github.com/OpenSCAP/openscap/commit/26b6cb16a1450d10eb5e14fa4f0ff62d48ff62fd.patch";
        includes = [ "swig/openscap.i" ];
        hash = "sha256-bRmf5jkS1PG6lpY+n/5yrkTH0sDpJV7w+yiRTqR7qqU=";
      })
    ];
})
