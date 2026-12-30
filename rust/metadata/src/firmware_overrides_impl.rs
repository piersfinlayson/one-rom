// Copyright (C) 2026 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! Handwritten accessor methods for [`OneromFirmwareOverrides`], and for the
//! settings in [`OneromMetadataHeader`] it overrides.
//!
//! The structs themselves are auto-generated from `rust/metadata/metadata_schema.toml`
//! and must not be edited. The bit layout encoded here is the authoritative
//! definition from that schema:
//!
//! `override_present[0]`:
//!   - bit 2: Fire MCU frequency override present
//!   - bit 3: Fire overclock override present
//!   - bit 4: Fire VREG override present
//!   - bit 5: Status LED override present
//!   - bit 6: SWD override present
//!
//! `override_value[0]`:
//!   - bit 1: Fire overclock enabled
//!   - bit 2: Status LED enabled
//!   - bit 3: SWD enabled

use crate::{
    DataDrive, DataSlew, FireFreq, FireVreg, MaybeKnown, OneromFirmwareOverrides,
    OneromMetadataHeader, OneromRuntimeInfo, OverrideState, addr_mon_min_cs_act_to_ns,
};

/// `slew`, or `None` where it isn't set.
fn set_slew(slew: Option<MaybeKnown<DataSlew>>) -> Option<MaybeKnown<DataSlew>> {
    slew.filter(|slew| *slew != MaybeKnown::Known(DataSlew::DataSlewNotSet))
}

/// `drive`, or `None` where it isn't set.
fn set_drive(drive: Option<MaybeKnown<DataDrive>>) -> Option<MaybeKnown<DataDrive>> {
    drive.filter(|drive| *drive != MaybeKnown::Known(DataDrive::DataDriveNotSet))
}

impl OneromMetadataHeader {
    /// Global data pin slew rate, or `None` if not set.
    pub fn data_slew(&self) -> Option<MaybeKnown<DataSlew>> {
        set_slew(self.data_slew_drive.slew)
    }

    /// Global data pin drive strength, or `None` if not set.
    pub fn data_drive(&self) -> Option<MaybeKnown<DataDrive>> {
        set_drive(self.data_slew_drive.drive)
    }
}

impl OneromRuntimeInfo {
    /// Data pin slew rate, or `None` if not recorded.
    pub fn data_slew(&self) -> Option<MaybeKnown<DataSlew>> {
        set_slew(self.data_slew_drive.slew)
    }

    /// Data pin drive strength, or `None` if not recorded.
    pub fn data_drive(&self) -> Option<MaybeKnown<DataDrive>> {
        set_drive(self.data_slew_drive.drive)
    }
}

impl OneromFirmwareOverrides {
    // override_present[0] bit positions
    const PRESENT_FIRE_FREQ: u8 = 1 << 2;
    const PRESENT_FIRE_OVERCLOCK: u8 = 1 << 3;
    const PRESENT_FIRE_VREG: u8 = 1 << 4;
    const PRESENT_LED: u8 = 1 << 5;
    const PRESENT_SWD: u8 = 1 << 6;

    // override_value[0] bit positions
    const VALUE_OVERCLOCK: u8 = 1 << 1;
    const VALUE_LED_ENABLED: u8 = 1 << 2;
    const VALUE_SWD_ENABLED: u8 = 1 << 3;

    /// Returns `true` if any override is set, in `override_present`,
    /// `override_states` or `addr_mon_min_cs_act`.
    pub fn any_present(&self) -> bool {
        self.override_present.iter().any(|&b| b != 0)
            || self.override_states.to_raw() != 0
            || self.addr_mon_min_cs_act_ns().is_some()
    }

    /// Standby at boot override, or `None` if not overridden.
    pub fn standby(&self) -> Option<MaybeKnown<OverrideState>> {
        self.override_states
            .standby
            .filter(|state| *state != MaybeKnown::Known(OverrideState::OverrideStateNotSet))
    }

    /// Data pin slew rate override, or `None` if not overridden.
    pub fn data_slew(&self) -> Option<MaybeKnown<DataSlew>> {
        set_slew(self.override_states.data_slew)
    }

    /// Data pin drive strength override, or `None` if not overridden.
    pub fn data_drive(&self) -> Option<MaybeKnown<DataDrive>> {
        set_drive(self.override_states.data_drive)
    }

    /// Address monitor minimum CS-active time override in nanoseconds, or
    /// `None` if not overridden.
    pub fn addr_mon_min_cs_act_ns(&self) -> Option<u16> {
        addr_mon_min_cs_act_to_ns(self.addr_mon_min_cs_act)
    }

    /// CPU frequency override in MHz, or `None` if not overridden.
    pub fn cpu_freq(&self) -> Option<FireFreq> {
        (self.override_present[0] & Self::PRESENT_FIRE_FREQ != 0).then_some(self.fire_freq)
    }

    /// VREG voltage override, or `None` if not overridden.
    ///
    /// The level is a fixed list the firmware can add to, so it arrives
    /// wrapped - see [`MaybeKnown`].
    pub fn vreg(&self) -> Option<MaybeKnown<FireVreg>> {
        (self.override_present[0] & Self::PRESENT_FIRE_VREG != 0).then_some(self.fire_vreg)
    }

    /// Status LED enabled override, or `None` if not overridden.
    pub fn led_enabled(&self) -> Option<bool> {
        (self.override_present[0] & Self::PRESENT_LED != 0)
            .then(|| self.override_value[0] & Self::VALUE_LED_ENABLED != 0)
    }

    /// SWD enabled override, or `None` if not overridden.
    pub fn swd_enabled(&self) -> Option<bool> {
        (self.override_present[0] & Self::PRESENT_SWD != 0)
            .then(|| self.override_value[0] & Self::VALUE_SWD_ENABLED != 0)
    }

    /// Overclock enabled override, or `None` if not overridden.
    pub fn overclock_enabled(&self) -> Option<bool> {
        (self.override_present[0] & Self::PRESENT_FIRE_OVERCLOCK != 0)
            .then(|| self.override_value[0] & Self::VALUE_OVERCLOCK != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ADDR_MON_MIN_CS_ACT_NOT_SET;

    fn overrides_with(present: u8, value: u8) -> OneromFirmwareOverrides {
        OneromFirmwareOverrides {
            override_present: [present, 0, 0, 0, 0, 0, 0, 0],
            override_value: [value, 0, 0, 0, 0, 0, 0, 0],
            fire_vreg: MaybeKnown::Known(FireVreg::FireVregStock),
            ..Default::default()
        }
    }

    #[test]
    fn any_present_empty() {
        assert!(!overrides_with(0, 0).any_present());
    }

    #[test]
    fn any_present_nonempty() {
        assert!(overrides_with(1 << 5, 0).any_present());
    }

    #[test]
    fn cpu_freq_absent() {
        assert_eq!(overrides_with(0, 0).cpu_freq(), None);
    }

    #[test]
    fn cpu_freq_present() {
        let mut o = overrides_with(1 << 2, 0);
        o.fire_freq = 200;
        assert_eq!(o.cpu_freq(), Some(200));
    }

    #[test]
    fn vreg_absent() {
        assert_eq!(overrides_with(0, 0).vreg(), None);
    }

    #[test]
    fn vreg_present() {
        let mut o = overrides_with(1 << 4, 0);
        o.fire_vreg = MaybeKnown::Known(FireVreg::FireVreg110v);
        assert_eq!(o.vreg(), Some(MaybeKnown::Known(FireVreg::FireVreg110v)));
    }

    #[test]
    fn led_absent() {
        assert_eq!(overrides_with(0, 0).led_enabled(), None);
    }

    #[test]
    fn led_present_on() {
        assert_eq!(overrides_with(1 << 5, 1 << 2).led_enabled(), Some(true));
    }

    #[test]
    fn led_present_off() {
        assert_eq!(overrides_with(1 << 5, 0).led_enabled(), Some(false));
    }

    #[test]
    fn swd_absent() {
        assert_eq!(overrides_with(0, 0).swd_enabled(), None);
    }

    #[test]
    fn swd_present_on() {
        assert_eq!(overrides_with(1 << 6, 1 << 3).swd_enabled(), Some(true));
    }

    #[test]
    fn swd_present_off() {
        assert_eq!(overrides_with(1 << 6, 0).swd_enabled(), Some(false));
    }

    #[test]
    fn overclock_absent() {
        assert_eq!(overrides_with(0, 0).overclock_enabled(), None);
    }

    #[test]
    fn overclock_present_on() {
        assert_eq!(
            overrides_with(1 << 3, 1 << 1).overclock_enabled(),
            Some(true)
        );
    }

    #[test]
    fn overclock_present_off() {
        assert_eq!(overrides_with(1 << 3, 0).overclock_enabled(), Some(false));
    }

    fn overrides_with_standby(state: OverrideState) -> OneromFirmwareOverrides {
        let mut o = overrides_with(0, 0);
        o.override_states.standby = Some(MaybeKnown::Known(state));
        o
    }

    #[test]
    fn standby_absent() {
        assert_eq!(overrides_with(0, 0).standby(), None);
        assert_eq!(
            overrides_with_standby(OverrideState::OverrideStateNotSet).standby(),
            None
        );
    }

    #[test]
    fn standby_present() {
        assert_eq!(
            overrides_with_standby(OverrideState::OverrideStateOn).standby(),
            Some(MaybeKnown::Known(OverrideState::OverrideStateOn))
        );
        assert_eq!(
            overrides_with_standby(OverrideState::OverrideStateOff).standby(),
            Some(MaybeKnown::Known(OverrideState::OverrideStateOff))
        );
    }

    #[test]
    fn any_present_standby_only() {
        assert!(overrides_with_standby(OverrideState::OverrideStateOn).any_present());
    }

    #[test]
    fn data_slew_and_drive_absent() {
        let mut o = overrides_with(0, 0);
        assert_eq!((o.data_slew(), o.data_drive()), (None, None));
        o.override_states.data_slew = Some(MaybeKnown::Known(DataSlew::DataSlewNotSet));
        o.override_states.data_drive = Some(MaybeKnown::Known(DataDrive::DataDriveNotSet));
        assert_eq!((o.data_slew(), o.data_drive()), (None, None));
        assert!(!o.any_present());

        let mut header = OneromMetadataHeader::default();
        assert_eq!((header.data_slew(), header.data_drive()), (None, None));
        header.data_slew_drive.slew = Some(MaybeKnown::Known(DataSlew::DataSlewNotSet));
        header.data_slew_drive.drive = Some(MaybeKnown::Known(DataDrive::DataDriveNotSet));
        assert_eq!((header.data_slew(), header.data_drive()), (None, None));
    }

    /// Each is read without the other set.
    #[test]
    fn data_slew_and_drive_present() {
        for slew in [DataSlew::DataSlewSlow, DataSlew::DataSlewFast] {
            let slew = Some(MaybeKnown::Known(slew));
            let mut o = overrides_with(0, 0);
            o.override_states.data_slew = slew;
            assert_eq!((o.data_slew(), o.data_drive()), (slew, None));
            assert!(o.any_present());

            let mut header = OneromMetadataHeader::default();
            header.data_slew_drive.slew = slew;
            assert_eq!((header.data_slew(), header.data_drive()), (slew, None));
        }
        for drive in [
            DataDrive::DataDrive2ma,
            DataDrive::DataDrive4ma,
            DataDrive::DataDrive8ma,
            DataDrive::DataDrive12ma,
        ] {
            let drive = Some(MaybeKnown::Known(drive));
            let mut o = overrides_with(0, 0);
            o.override_states.data_drive = drive;
            assert_eq!((o.data_slew(), o.data_drive()), (None, drive));
            assert!(o.any_present());

            let mut header = OneromMetadataHeader::default();
            header.data_slew_drive.drive = drive;
            assert_eq!((header.data_slew(), header.data_drive()), (None, drive));
        }
    }

    fn overrides_with_addr_mon_min_cs_act(value: u8) -> OneromFirmwareOverrides {
        let mut o = overrides_with(0, 0);
        o.addr_mon_min_cs_act = value;
        o
    }

    #[test]
    fn addr_mon_min_cs_act_absent() {
        assert_eq!(overrides_with(0, 0).addr_mon_min_cs_act_ns(), None);
        assert_eq!(
            overrides_with_addr_mon_min_cs_act(ADDR_MON_MIN_CS_ACT_NOT_SET)
                .addr_mon_min_cs_act_ns(),
            None
        );
    }

    #[test]
    fn addr_mon_min_cs_act_present() {
        assert_eq!(
            overrides_with_addr_mon_min_cs_act(0).addr_mon_min_cs_act_ns(),
            Some(0)
        );
        assert_eq!(
            overrides_with_addr_mon_min_cs_act(14).addr_mon_min_cs_act_ns(),
            Some(140)
        );
    }

    #[test]
    fn any_present_addr_mon_min_cs_act_only() {
        assert!(overrides_with_addr_mon_min_cs_act(0).any_present());
    }
}
