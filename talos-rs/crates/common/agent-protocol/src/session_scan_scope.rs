/// Which Sessions this runtime may drive during background automation scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionScanScope {
    All,
    Selected,
    Disabled,
}
