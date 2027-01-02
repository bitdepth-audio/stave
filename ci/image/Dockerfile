# ctrl:image/stave-ci: what every bitdepth-audio gate runs on (ci/land.yaml,
# ci/stave-plugins/land.yaml): ctrl's session image plus every tool
# ci/tools.sh pins, baked from main's pins. Built and promoted by
# ci/image.yaml (the bitdepth-audio project's `image` queue).
#
# ci/tools.sh stays the one place a version and its checksum are written:
# this recipe runs it. The image carries the script and rust-toolchain.toml
# it was built from at /opt/stave-ci, so stave-plugins' gate (which checks
# out only stave-plugins) runs the same tools, and CI_TOOLS_BAKED tells a
# checkout's ci/tools.sh where the baked versions are.
#
# The build context is exactly ci/tools.sh and rust-toolchain.toml
# (ci/image.yaml passes them), so the build input tag changes only with a pin.

# The session image, by digest: ctrl:image/session's stable (promoted
# 2027-01-02 06:33Z; `ctrl events ctrl:image/session`, change channel-promoted).
# ctrl deletes a digest once no channel holds it, so when stable moves on,
# repin here or the build fails at FROM with "not found".
ARG SESSION=box.tail44c8d6.ts.net:8080/cmd-ctrl/image/session@sha256:7517a0f0fd61ff5242dae62539d15af43067aa357dd194a5df8505a2e5701ce1
FROM ${SESSION}

USER root
COPY ci/tools.sh /opt/stave-ci/ci/tools.sh
COPY rust-toolchain.toml /opt/stave-ci/rust-toolchain.toml
RUN set -eu; \
    CI_TOOLS=/opt/stave-ci/tools bash /opt/stave-ci/ci/tools.sh install \
      alsa cargo-deny cargo-machete rust rust-msrv cmake clap-validator vst3-validator actions-runner; \
    npm install --prefix /opt/stave-ci/playwright --no-save playwright@1.58.0; \
    PLAYWRIGHT_BROWSERS_PATH=/opt/stave-ci/playwright/browsers \
      /opt/stave-ci/playwright/node_modules/.bin/playwright install --with-deps chromium; \
    rm -rf /opt/stave-ci/tools/*.tmp.*; \
    chmod -R a+rX,go-w /opt/stave-ci

ENV CI_TOOLS_BAKED=/opt/stave-ci/tools
ENV PLAYWRIGHT_BROWSERS_PATH=/opt/stave-ci/playwright/browsers

USER ctrl-run
RUN env -i PATH=/usr/local/bin:/usr/bin:/bin PLAYWRIGHT_BROWSERS_PATH=/opt/stave-ci/playwright/browsers \
      node -e 'require("/opt/stave-ci/playwright/node_modules/playwright").chromium.launch({headless:true,args:["--enable-unsafe-swiftshader","--use-angle=swiftshader"]}).then(b=>b.close())'

# As the run user, with a run's environment: every baked tool resolves and runs.
RUN env -i PATH=/usr/local/bin:/usr/bin:/bin CI_TOOLS=/tmp/none CI_TOOLS_BAKED=/opt/stave-ci/tools \
      bash -c 'set -eu; t=/opt/stave-ci/ci/tools.sh; \
        bash $t run sh -c "cargo --version && cargo clippy --version && cargo deny --version && cargo machete --version && cmake --version && clap-validator --version && test -x \"\$VALIDATOR\" && pkg-config --modversion alsa"; \
        bash $t run --rust "$(sed -n "s/^MSRV=//p" $t)" cargo --version; \
        bash $t runner --version; \
        python3 -m venv /tmp/venv-check && rm -rf /tmp/venv-check; \
        test ! -e /tmp/none'
