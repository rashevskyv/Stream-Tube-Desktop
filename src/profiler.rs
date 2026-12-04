//! Sampling profiler for the UI thread (Windows, STREAMTUBE_PROFILE=1): every 5 ms it
//! suspends the thread, walks its stack, and every 20 s prints the hottest functions.
use std::collections::HashMap;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::Debug::*;
use windows::Win32::System::Threading::*;

pub fn start() {
    if std::env::var_os("STREAMTUBE_PROFILE").is_none() {
        return;
    }
    let tid = unsafe { GetCurrentThreadId() };
    std::thread::spawn(move || unsafe { run(tid) });
}

unsafe fn run(tid: u32) {
    let Ok(th) = (unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, false, tid) }) else { return };
    let process = unsafe { GetCurrentProcess() };
    let path = std::ffi::CString::new(std::env::var("STREAMTUBE_PDB_DIR").unwrap_or_default()).unwrap();
    unsafe {
        SymSetOptions(SYMOPT_DEFERRED_LOADS | SYMOPT_UNDNAME | SYMOPT_LOAD_LINES);
        let _ = SymInitialize(process, windows::core::PCSTR(path.as_ptr() as _), true);
    }
    let mut samples: Vec<Vec<u64>> = Vec::new();
    let mut last = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let st = unsafe { walk(process, th) };
        if !st.is_empty() {
            samples.push(st);
        }
        if last.elapsed().as_secs() >= 20 {
            unsafe { report(process, &samples) };
            samples.clear();
            last = std::time::Instant::now();
        }
    }
}

unsafe fn walk(process: HANDLE, th: HANDLE) -> Vec<u64> {
    // no allocation while the thread is suspended: it may hold the heap lock
    let mut out = Vec::with_capacity(64);
    let mut ctx: Box<CONTEXT> = Box::new(unsafe { std::mem::zeroed() });
    if unsafe { SuspendThread(th) } == u32::MAX {
        return out;
    }
    ctx.ContextFlags = CONTEXT_FLAGS(0x0010_0000 | 0x1 | 0x2); // AMD64 control + integer
    if unsafe { GetThreadContext(th, &mut *ctx) }.is_ok() {
        let mut f: STACKFRAME64 = unsafe { std::mem::zeroed() };
        f.AddrPC.Offset = ctx.Rip;
        f.AddrPC.Mode = AddrModeFlat;
        f.AddrFrame.Offset = ctx.Rbp;
        f.AddrFrame.Mode = AddrModeFlat;
        f.AddrStack.Offset = ctx.Rsp;
        f.AddrStack.Mode = AddrModeFlat;
        for _ in 0..64 {
            let ok = unsafe {
                StackWalk64(0x8664, process, th, &mut f, &mut *ctx as *mut _ as *mut _, None, Some(ftab), Some(mbase), None)
            };
            if !ok.as_bool() || f.AddrPC.Offset == 0 {
                break;
            }
            out.push(f.AddrPC.Offset);
        }
    }
    unsafe { ResumeThread(th) };
    out
}

unsafe fn name(process: HANDLE, addr: u64) -> String {
    let mut buf = vec![0u8; std::mem::size_of::<SYMBOL_INFO>() + 512];
    let si = buf.as_mut_ptr() as *mut SYMBOL_INFO;
    unsafe {
        (*si).SizeOfStruct = std::mem::size_of::<SYMBOL_INFO>() as u32;
        (*si).MaxNameLen = 511;
        let mut disp = 0u64;
        if SymFromAddr(process, addr, Some(&mut disp), si).is_ok() {
            let n = std::slice::from_raw_parts((*si).Name.as_ptr() as *const u8, (*si).NameLen as usize);
            String::from_utf8_lossy(n).into_owned()
        } else {
            format!("{addr:#x}")
        }
    }
}

unsafe fn report(process: HANDLE, samples: &[Vec<u64>]) {
    let mut cache: HashMap<u64, String> = HashMap::new();
    let mut selfc: HashMap<String, usize> = HashMap::new();
    let mut incl: HashMap<String, usize> = HashMap::new();
    for s in samples {
        let mut seen = std::collections::HashSet::new();
        for (i, a) in s.iter().enumerate() {
            let n = cache.entry(*a).or_insert_with(|| unsafe { name(process, *a) }).clone();
            if i == 0 {
                *selfc.entry(n.clone()).or_default() += 1;
            }
            if seen.insert(n.clone()) {
                *incl.entry(n).or_default() += 1;
            }
        }
    }
    let top = |m: HashMap<String, usize>| {
        let mut v: Vec<_> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.into_iter().take(15).collect::<Vec<_>>()
    };
    eprintln!("[profile] {} samples", samples.len());
    for (n, c) in top(selfc) {
        eprintln!("[profile-self] {c:5} {n}");
    }
    let mut app: Vec<_> = incl.into_iter().filter(|(n, _)| n.contains("streamtube") || n.contains("cshO80QDa9DQv")).collect();
    app.sort_by(|a, b| b.1.cmp(&a.1));
    for (n, c) in app.into_iter().take(60) {
        eprintln!("[profile-incl] {c:5} {}", n.chars().take(220).collect::<String>());
    }
}

unsafe extern "system" fn ftab(p: HANDLE, a: u64) -> *mut core::ffi::c_void {
    unsafe { SymFunctionTableAccess64(p, a) }
}

unsafe extern "system" fn mbase(p: HANDLE, a: u64) -> u64 {
    unsafe { SymGetModuleBase64(p, a) }
}
