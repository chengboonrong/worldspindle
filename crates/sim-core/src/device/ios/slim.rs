//! `services: slim` (ADR 0013): background services a simulator does not start.
//! A deny-list, so a job this file does not know keeps running and costs only
//! memory. A job turned off by mistake can hang whatever waits for it.
use super::{Error, Result};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Jobs seen running in a full iOS 27.0 simulator that serve features left to
/// `services: full`. Never add these: without `sleepd` SpringBoard spins,
/// without `nanoregistryd` `simctl install` and `launch` never return, and
/// without `appprotectiond` `simctl install` hangs.
pub(super) const OFF: &[&str] = &[
    // Siri, dictation and on-device intelligence
    "com.apple.assistant_cdmd",
    "com.apple.assistantd",
    "com.apple.corespeechd",
    "com.apple.generativeexperiencesd",
    "com.apple.intelligencecontextd",
    "com.apple.intelligenceflowd",
    "com.apple.intelligenceplatformd",
    "com.apple.linkd",
    "com.apple.mlhostd",
    "com.apple.modelcatalogd",
    "com.apple.modelmanagerd",
    "com.apple.siri.context.service",
    "com.apple.siriactionsd",
    "com.apple.siriinferenced",
    "com.apple.siriknowledged",
    "com.apple.sirittsd",
    "com.apple.suggestd",
    "com.apple.textunderstandingd",
    "com.apple.voicebankingd",
    // Spotlight
    "com.apple.fileindexerd",
    "com.apple.hybridsearchd",
    "com.apple.parsec-fbf",
    "com.apple.parsecd",
    "com.apple.searchd",
    "com.apple.spotlightknowledged.updater",
    // Widgets, Live Activities and wallpaper
    "com.apple.PosterBoard",
    "com.apple.chronod",
    "com.apple.liveactivitiesd",
    // Health, Home and Apple Watch
    "com.apple.activityawardsd",
    "com.apple.fitcore",
    "com.apple.fitnesscoachingd",
    "com.apple.fitnessintelligenced",
    "com.apple.healthd",
    "com.apple.homed",
    "com.apple.homeeventsd",
    "com.apple.nanoprefsyncd.2",
    "com.apple.nanotimekitcompaniond",
    "com.apple.replicatord",
    "com.apple.wcd",
    // Apple's own apps
    "com.apple.Maps.mapssyncd",
    "com.apple.SafariBookmarksSyncAgent",
    "com.apple.WebBookmarks.webbookmarksd",
    "com.apple.avatarsd",
    "com.apple.dataaccess.dataaccessd",
    "com.apple.email.maild",
    "com.apple.gamed",
    "com.apple.geoanalyticsd",
    "com.apple.icloudmailagent",
    "com.apple.mediaanalysisd",
    "com.apple.navd",
    "com.apple.newsd",
    "com.apple.photoanalysisd",
    "com.apple.remindd",
    "com.apple.weatherd",
    // Apple Account, iCloud, Wallet and the stores
    "com.apple.ClipServices.clipserviced",
    "com.apple.akd",
    "com.apple.amsaccountsd",
    "com.apple.amsengagementd",
    "com.apple.ap.adprivacyd",
    "com.apple.ap.promotedcontentd",
    "com.apple.appleaccountd",
    "com.apple.appstored",
    "com.apple.assetsubscriptiond",
    "com.apple.businessservicesd",
    "com.apple.cdpd",
    "com.apple.cksharingmanagementd",
    "com.apple.cloudd",
    "com.apple.cmfsyncagent",
    "com.apple.coreidvd",
    "com.apple.familycircled",
    "com.apple.financed",
    "com.apple.itunescloudd",
    "com.apple.itunesstored",
    "com.apple.managedappdistributiond",
    "com.apple.jetpackassetd",
    "com.apple.managedassetsd",
    "com.apple.medialibraryd",
    "com.apple.passd",
    "com.apple.storekitd",
    "com.apple.syncdefaultsd",
    "com.apple.videosubscriptionsd",
    // Push, calls, messages and nearby devices
    "com.apple.apsd",
    "com.apple.carkitd",
    "com.apple.communicationtrustd",
    "com.apple.deviceaccessd",
    "com.apple.findmy.findmylocated",
    "com.apple.identityservicesd",
    "com.apple.ids_simd",
    "com.apple.rapportd",
    "com.apple.sociallayerd",
    "com.apple.telephonyutilities.callservicesd",
    "com.apple.tvremoted",
    // Screen Time, setup, experiments and diagnostics
    "com.apple.FamilyControlsAgent",
    "com.apple.ScreenTimeAgent",
    "com.apple.ScreenTimeSettingsAgent",
    "com.apple.UsageTrackingAgent",
    "com.apple.diagnosticextensionsd",
    "com.apple.followupd",
    "com.apple.ind",
    "com.apple.peopled",
    "com.apple.purplebuddy.budd",
    "com.apple.triald",
];

/// The launchd domain a simulator's services live in.
pub(super) const DOMAIN: &str = "user/foreground";

/// `simctl boot --disabledJob` writes a file iOS 27.0 does not read. The one it
/// does read is in this folder.
const FILE: &str = "disabled.plist";
fn folder(launchd: &Path, udid: &str) -> PathBuf {
    launchd.join(format!("com.apple.CoreSimulator.SimDevice.{udid}"))
}

fn plist() -> String {
    let rows: String = OFF
        .iter()
        .map(|label| format!("<key>{label}</key><true/>\n"))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n{rows}</dict></plist>\n"
    )
}

/// Call between creating and booting the simulator. An existing file is an
/// error: a simulator this run created has none.
pub(super) fn turn_off(launchd: &Path, udid: &str) -> io::Result<()> {
    let folder = folder(launchd, udid);
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.create(&folder)?;
    fs::File::create_new(folder.join(FILE))?.write_all(plist().as_bytes())
}

/// How many services `launchctl print-disabled` reports off. An error unless
/// it lists every one asked for.
pub(super) fn confirm(out: &[u8]) -> Result<usize> {
    let text = String::from_utf8_lossy(out);
    let off: Vec<&str> = text
        .lines()
        .filter_map(|l| l.trim().strip_suffix("\" => disabled")?.strip_prefix('"'))
        .collect();
    match OFF.iter().filter(|label| !off.contains(label)).count() {
        0 => Ok(off.len()),
        n => Err(Error::Tool(
            "launchctl print-disabled",
            format!("the simulator did not turn off {n} services"),
        )),
    }
}

/// Removes the file. A simulator with full services has none.
pub(super) fn remove(launchd: &Path, udid: &str) -> io::Result<()> {
    use io::ErrorKind::{NotADirectory, NotFound};
    match fs::remove_file(folder(launchd, udid).join(FILE)) {
        Err(e) if !matches!(e.kind(), NotFound | NotADirectory) => Err(e),
        _ => Ok(()),
    }
}
