//! MIDI input for the standalone: `stave-midi`'s input (CoreMIDI,
//! WinMM, the ALSA sequencer; PipeWire and JACK MIDI appear in the last
//! through their bridges), from the sources the settings choose, channel
//! messages only.

use crate::settings::Midi;

/// The MIDI sources on this machine, by name.
pub(crate) fn sources() -> Vec<String> {
    stave_midi::sources().into_iter().map(|s| s.name).collect()
}

/// Open MIDI input; dropping it closes every connection.
pub(crate) struct Input {
    _input: stave_midi::Input,
}

/// Open MIDI input from every source the choice names, now and as they
/// are plugged in (`Midi::None`: no input, `Ok(None)`). `deliver` gets
/// each channel message on the system's MIDI thread, one call at a time.
pub(crate) fn open(
    choice: &Midi,
    client: &str,
    mut deliver: impl FnMut([u8; 3]) + Send + 'static,
) -> Result<Option<Input>, String> {
    if matches!(choice, Midi::None) {
        return Ok(None);
    }
    let choice = choice.clone();
    let input = stave_midi::Input::open(
        client,
        move |source| chooses(&choice, &source.name),
        move |_source, _time, message| {
            if is_channel_message(message) {
                deliver(message);
            }
        },
        // Nothing sleeps on this input: the audio callback polls.
        || {},
    )?;
    Ok(Some(Input { _input: input }))
}

/// Whether `choice` takes the source called `name`.
fn chooses(choice: &Midi, name: &str) -> bool {
    match choice {
        Midi::None => false,
        Midi::All => true,
        Midi::Named(chosen) => chosen == name,
    }
}

/// A channel message (note, controller, program, pressure, bend), as
/// against the system common ones `stave-midi` also delivers.
fn is_channel_message(message: [u8; 3]) -> bool {
    (0x80..0xF0).contains(&message[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_takes_the_sources_it_names() {
        let named = Midi::Named("Keystep 37".into());
        assert!(chooses(&named, "Keystep 37"));
        assert!(!chooses(&named, "Keystep 37 MIDI 2"));
        assert!(!chooses(&named, ""));
        assert!(chooses(&Midi::All, "Keystep 37") && chooses(&Midi::All, ""));
        assert!(!chooses(&Midi::None, "Keystep 37"));
    }

    #[test]
    fn channel_messages_pass_and_system_common_do_not() {
        for status in [0x80, 0x9F, 0xA0, 0xB3, 0xC1, 0xD0, 0xEF] {
            assert!(is_channel_message([status, 1, 2]), "{status:#x}");
        }
        for status in [0xF1, 0xF2, 0xF3, 0xF6] {
            assert!(!is_channel_message([status, 1, 2]), "{status:#x}");
        }
    }

    #[test]
    fn a_chosen_source_reaches_deliver_and_another_does_not() {
        use std::sync::mpsc;
        use std::time::Duration;
        // Sources this process publishes, where the system lets it
        // (not WinMM; not Linux without the sequencer, which CI makes a
        // failure with STAVE_REQUIRE_ALSA_SEQ once it has loaded one).
        // Named for this process: other tests publish sources meanwhile.
        let name = |what: &str| format!("stave-standalone test {what} {}", std::process::id());
        let Ok(keys) = stave_midi::VirtualSource::new(&name("keys")) else {
            assert!(std::env::var_os("STAVE_REQUIRE_ALSA_SEQ").is_none());
            eprintln!("no virtual MIDI source here: the loopback is not tested");
            return;
        };
        let other = stave_midi::VirtualSource::new(&name("other")).unwrap();
        let chosen = sources()
            .into_iter()
            .find(|n| n.contains(&name("keys")))
            .expect("the published source is listed");
        let (deliver, delivered) = mpsc::channel();
        let input = open(&Midi::Named(chosen), "stave-standalone test", move |m| {
            let _ = deliver.send(m);
        });
        let input = input.unwrap().expect("an input for a named source");
        other.send(&[0x90, 1, 1]).unwrap();
        // Song select (system common) is not for a plugin; the notes are.
        keys.send(&[0xF3, 5, 0x91, 60, 100, 60, 0]).unwrap();
        let wait = Duration::from_secs(2);
        assert_eq!(delivered.recv_timeout(wait), Ok([0x91, 60, 100]));
        assert_eq!(delivered.recv_timeout(wait), Ok([0x91, 60, 0]));
        drop(input);
        assert!(delivered.try_recv().is_err());
    }

    #[test]
    fn no_choice_opens_no_input() {
        let opened = open(&Midi::None, "test", |_| {});
        assert!(matches!(opened, Ok(None)));
    }
}
