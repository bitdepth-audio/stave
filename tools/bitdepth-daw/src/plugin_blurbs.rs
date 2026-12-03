//! What each Bitdepth plugin is, in a few words: a category and one line,
//! shown under its name wherever plugins are picked (and searched).

/// `(category, what it is)` for a Bitdepth plugin by name.
pub fn blurb(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "Aeolian" => (
            "Resonator",
            "Sympathetic string harp: strings that ring with what you play",
        ),
        "Alnico" => (
            "Instrument",
            "DI electric guitar and bass, physically modelled",
        ),
        "Anvil" => ("Amp", "Metal amp head, physically modelled"),
        "Ballast" => (
            "Bass",
            "Bass enhancer: harmonics so small speakers carry the low notes",
        ),
        "Chime" => ("Instrument", "Polyphonic sine/saw synth"),
        "Contour" => (
            "EQ",
            "Dynamic EQ with resonance taming (adds ~46 ms latency)",
        ),
        "Dynamo" => ("Experimental", "The impossible machine"),
        "Eddy" => ("Delay", "Delay and chorus with motion and diffusion"),
        "Engram" => (
            "Reverb",
            "A reverb that remembers what you played and plays it back",
        ),
        "Forge" => (
            "Saturation",
            "Two-stage amp-style clipping with slew grit and iron",
        ),
        "Halo" => ("Amp", "High-headroom clean amp that blooms"),
        "Heirloom" => (
            "Lo-fi",
            "Reverse machines played off a worn record: wobble and age",
        ),
        "Lodestone" => ("Distortion", "Magnetic distortion that sticks and slips"),
        "Lucid" => (
            "Mastering EQ",
            "Automatic 40-band EQ that hears what is masked",
        ),
        "Meridian" => ("Utility", "Pan and stereo width"),
        "MultibandComp" => ("Dynamics", "3-band compressor with per-band saturation"),
        "Opal" => ("Instrument", "4-operator FM synth: bells, keys, plucks"),
        "Replica" => (
            "Amp capture",
            "Neural models of amps and pedals, cabinet and room IRs",
        ),
        "Revenant" => (
            "Generative",
            "Learns your playing and keeps playing when you stop",
        ),
        "Ribbon" => ("Delay", "Tape echo with a real loop and an erase head"),
        "Saga" => (
            "Delay / reverb",
            "Reverse delays and reverbs on a clock you can pull",
        ),
        "Shiver" => (
            "Modulation",
            "Tremolo: amplitude, bias, harmonic, pan, chop, warble",
        ),
        "Smear" => ("Texture", "Spectral soundscapes that grow out of the input"),
        "Tolex" => ("Cabinet", "Guitar speaker cabinet, built not sampled"),
        "Undertow" => ("Sub", "Pitch-tracking sub octave from the input itself"),
        "Vault" => ("Reverb", "Rooms, plates and spaces"),
        "Worldline" => (
            "Time warp",
            "Draw where in the past the playhead sits, step by step",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_plugins_say_what_they_are_and_unknown_ones_do_not_guess() {
        assert_eq!(super::blurb("Vault").map(|b| b.0), Some("Reverb"));
        assert!(super::blurb("Nothing Like It").is_none());
    }
}
