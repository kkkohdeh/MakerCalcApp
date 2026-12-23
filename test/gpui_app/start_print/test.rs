use super::*;

fn channel(id: u32, material: &str, color: &str) -> GcodeMaterialChannel {
    GcodeMaterialChannel {
        id,
        material: Some(material.to_owned()),
        color: Some(color.to_owned()),
        weight_g: None,
    }
}

fn slot(id: u32, material: &str, color: &str) -> FilamentSupplyTelemetry {
    FilamentSupplyTelemetry {
        id: ElementId(id),
        filament_present: Some(true),
        material: Some(material.to_owned()),
        color: Some(color.to_owned()),
        ..Default::default()
    }
}

#[test]
fn slots_are_suggested_only_when_the_match_is_unambiguous() {
    let slots = [
        slot(1, "PLA", "#FF0000"),
        slot(2, "PLA", "#00ff00"),
        slot(3, "PETG", "#000000"),
    ];
    let slots: Vec<_> = slots.iter().collect();
    let channels = [
        channel(0, "PLA+", "#00FF00"),
        channel(1, "PETG", "#FFFFFF"),
        channel(2, "PLA", "#123456"),
        channel(3, "PET", "#000000"),
    ];
    assert_eq!(
        suggest(&channels, &slots),
        Assignments::from([(0, ElementId(2)), (1, ElementId(3))])
    );
}

#[test]
fn an_empty_slot_is_never_suggested() {
    let mut empty = slot(1, "PLA", "#FF0000");
    empty.filament_present = Some(false);
    assert!(suggest(&[channel(0, "PLA", "#FF0000")], &[&empty]).is_empty());
}

#[test]
fn a_nozzle_or_material_mismatch_warns_and_missing_readings_do_not() {
    let mut facts = GcodeFacts::default();
    facts.print.nozzle_diameter_mm = Some(0.4);
    facts.filament.material = Some("PLA".to_owned());
    assert_eq!(mismatches(&facts, &[0.6], None, Some("PETG")).len(), 2);
    assert!(mismatches(&facts, &[0.4, 0.6], None, Some("PLA+")).is_empty());
    assert!(mismatches(&facts, &[], None, None).is_empty());

    facts.filament.material = Some("PLA;PETG".to_owned());
    assert!(mismatches(&facts, &[], None, Some("ABS")).is_empty());
}

#[test]
fn the_assigned_slot_is_the_one_compared() {
    let mut facts = GcodeFacts::default();
    facts.material_channels = vec![channel(0, "PLA", "#FF0000")];
    let slots = [slot(1, "PLA", "#FF0000"), slot(2, "ABS", "#FF0000")];
    let slots: Vec<_> = slots.iter().collect();
    let warned = |id| {
        let assignments = Assignments::from([(0, ElementId(id))]);
        mismatches(&facts, &[], Some((&assignments, &slots)), None).len()
    };
    assert_eq!((warned(1), warned(2)), (0, 1));
}
