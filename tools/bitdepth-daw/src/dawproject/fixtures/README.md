# DAWproject reference examples

Every `.dawproject` in `target/` was written by the reference library,
github.com/bitwig/dawproject at ee4dcdde (MIT, see `LICENSE`), by its own
`DawProjectTest` (`mvn test -Dtest=DawProjectTest`), unchanged. The layout
(`target/` beside `test-data/`) is the repository's, so the example that
names `../test-data/white-glasses.wav` finds it.

One change: `test-data/white-glasses.wav` is a stand-in with the original's
format and length (44.1 kHz, stereo, 16-bit, 3.097 s) holding a short tone
burst and silence, so the fourteen audio examples that embed it stay small.

`AudioFILE_WITH_ABSOLUTE_PATH` names the file by the absolute path of the
machine that generated it, which no other machine has: its import reports
the file as missing.

`*.report.txt` are the expected import reports (see `dawproject::import`'s
tests).
