//! Exports started in an app session (in the background, as the desktop app runs them) render on
//! the host's own GPU device once the host shares it (`assembly_export::gpu::set_shared_device`,
//! what the desktop app does with its monitor device): `renderer` is "gpu" with Export ▸ GPU
//! rendering Auto (the default), and with Off the file is byte-identical to an export made with
//! no GPU device at all.

use assembly_engine::Session;
use serde_json::json;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

/// A session with 2 s of bars on V1 of a 320×180 sequence.
fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 24})).unwrap();
    let item = s.execute("file.newBarsAndTone", json!({"seconds": 2})).unwrap()["item"].clone();
    s.execute("timeline.place", json!({"item": item, "track": "V1", "time": 0, "duration": assembly_time::TICKS_PER_SECOND})).unwrap();
    s
}

/// Export in the background (as the app does: `"wait": false`), wait for the job, return the
/// file's bytes and the report's renderer.
fn export(path: &std::path::Path, gpu: &str) -> (Vec<u8>, String) {
    let mut s = session();
    s.execute(
        "file.exportMedia",
        json!({"path": path.to_string_lossy(), "format": "prores", "settings": {"hardwareEncoding": false, "gpu": gpu, "includeAudio": false}, "wait": false}),
    )
    .unwrap();
    let job = s.jobs.last().expect("export job");
    let t0 = std::time::Instant::now();
    let report = loop {
        if let Some(r) = job.result.lock().unwrap().clone() {
            break r.unwrap_or_else(|e| panic!("export failed: {e}"));
        }
        assert!(t0.elapsed().as_secs() < 300, "export did not finish");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    (std::fs::read(path).unwrap(), report.renderer)
}

#[test]
fn app_exports_render_on_the_shared_device_and_off_stays_exact() {
    let Some(dev) = device() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    let dir = std::env::temp_dir().join(format!("fc-app-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // no device shared yet: the CPU reference
    let (reference, r) = export(&dir.join("none.mov"), "off");
    assert_eq!(r, "cpu");
    let (auto_without, r) = export(&dir.join("auto-none.mov"), "auto");
    assert_eq!(r, "cpu", "no device: Auto renders on the CPU");
    assert!(auto_without == reference, "no device: Auto is the CPU reference");

    assembly_export::gpu::set_shared_device(Some(dev));
    let (off, r) = export(&dir.join("off.mov"), "off");
    assert_eq!(r, "cpu");
    assert!(off == reference, "gpu off with a device: not byte-identical to the CPU reference");
    let (_, r) = export(&dir.join("auto.mov"), "auto");
    assert_eq!(r, "gpu", "the default (Auto) renders on the shared device");

    assembly_export::gpu::set_shared_device(None);
    let (_, r) = export(&dir.join("auto-after.mov"), "auto");
    assert_eq!(r, "cpu", "after the host withdraws its device");
    let _ = std::fs::remove_dir_all(&dir);
}
