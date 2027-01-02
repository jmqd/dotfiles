{ theharvester }:
theharvester.overridePythonAttrs (old: {
  # Upstream caps flit_core below the 4.x that nixpkgs ships, and
  # pythonRelaxDeps covers only runtime dependencies. --replace-fail stops the
  # build once upstream lifts the cap, so this override can go.
  postPatch = (old.postPatch or "") + ''
    substituteInPlace pyproject.toml \
      --replace-fail 'flit_core >=3.11,<4' 'flit_core >=3.11'
  '';
})
