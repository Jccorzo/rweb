//! GPU memory accounting: sizes, refusals before creation, release on drop, resizes, owners.

use rweb_3d::quota::{
    BufferKind, DEFAULT_BUDGET_BYTES, FakeGpu, GpuAccount, GpuAlloc, OwnerId, QuotaAllocator,
    QuotaError, TextureFormat, TextureUse, VramLedger,
};

const MIB: u64 = 1024 * 1024;

#[test]
fn sizes_follow_format_mips_layers_and_samples() {
    let t = |format, w, h, layers, mips, samples| GpuAlloc::Texture {
        format,
        width: w,
        height: h,
        layers,
        mip_levels: mips,
        samples,
        usage: TextureUse::Sampled,
    };
    assert_eq!(
        t(TextureFormat::Rgba8Unorm, 256, 256, 1, 1, 1).bytes(),
        Some(256 * 256 * 4)
    );
    // A full mip chain of 256² is 1 + 1/4 + 1/16 + ... of the base.
    let chain: u64 = (0..9).map(|l| (256u64 >> l).pow(2)).sum();
    assert_eq!(
        t(TextureFormat::Rgba8Unorm, 256, 256, 1, 9, 1).bytes(),
        Some(chain * 4)
    );
    // Non-square chains stop shrinking at 1.
    assert_eq!(
        t(TextureFormat::R8Unorm, 4, 1, 1, 3, 1).bytes(),
        Some(4 + 2 + 1)
    );
    assert_eq!(
        t(TextureFormat::Depth32Float, 100, 50, 1, 1, 4).bytes(),
        Some(100 * 50 * 4 * 4)
    );
    assert_eq!(
        t(TextureFormat::Rgba32Float, 2, 2, 6, 1, 1).bytes(),
        Some(2 * 2 * 16 * 6)
    );
    // Zero and overflowing sizes have no size.
    assert_eq!(t(TextureFormat::Rgba8Unorm, 0, 1, 1, 1, 1).bytes(), None);
    assert_eq!(t(TextureFormat::Rgba8Unorm, 1, 1, 1, 0, 1).bytes(), None);
    assert_eq!(
        t(
            TextureFormat::Rgba32Float,
            u32::MAX,
            u32::MAX,
            u32::MAX,
            1,
            u32::MAX
        )
        .bytes(),
        None
    );
    assert_eq!(GpuAlloc::buffer(BufferKind::Vertex, 123).bytes(), Some(123));
}

#[test]
fn an_allocation_over_budget_is_refused_before_anything_is_created() {
    let account = GpuAccount::standalone(DEFAULT_BUDGET_BYTES);
    let mut alloc = QuotaAllocator::new(FakeGpu::default(), account.clone());
    let a = alloc.buffer(BufferKind::Vertex, 40 * MIB, "a").unwrap();
    let e = alloc.buffer(BufferKind::Vertex, 30 * MIB, "b").unwrap_err();
    assert_eq!(
        e,
        QuotaError::Exceeded {
            requested: 30 * MIB,
            used: 40 * MIB,
            budget: 64 * MIB
        }
    );
    assert!(e.to_string().contains("quota exceeded"), "{e}");
    assert_eq!(
        alloc.backend().buffers_created,
        1,
        "the refused buffer was never created"
    );
    // A texture whose size cannot be computed is refused too.
    let bad = GpuAlloc::texture_2d(TextureFormat::Rgba8Unorm, 0, 10, TextureUse::Sampled);
    assert!(matches!(
        alloc.texture(bad, "bad"),
        Err(QuotaError::BadSize(_))
    ));
    assert_eq!(alloc.backend().textures_created, 0);
    assert_eq!(account.ledger().borrow().refused(), 2);
    // Freeing returns the bytes.
    drop(a);
    assert_eq!(account.bytes(), 0);
    alloc.buffer(BufferKind::Vertex, 30 * MIB, "b").unwrap();
}

#[test]
fn a_resize_accounts_for_the_new_targets_before_releasing_the_old() {
    let account = GpuAccount::standalone(10 * MIB);
    let mut alloc = QuotaAllocator::new(FakeGpu::default(), account.clone());
    let target = |w, h| {
        GpuAlloc::texture_2d(
            TextureFormat::Rgba8UnormSrgb,
            w,
            h,
            TextureUse::RenderTarget,
        )
    };
    // 1024 × 1024 × 4 = 4 MiB.
    let mut current = alloc.texture(target(1024, 1024), "color").unwrap();
    assert_eq!(current.bytes(), 4 * MIB);
    // Growing to 6 MiB needs 4 + 6 = 10 MiB at the moment of the swap: allowed, just.
    let bigger = alloc.texture(target(1024, 1536), "color").unwrap();
    assert_eq!(account.bytes(), 10 * MIB);
    current = bigger;
    assert_eq!(
        account.bytes(),
        6 * MIB,
        "the old target was released after the swap"
    );
    // Growing to 8 MiB would need 14 MiB at the swap: refused, and the current target stays.
    assert!(alloc.texture(target(2048, 1024), "color").is_err());
    assert_eq!(account.bytes(), 6 * MIB);
    assert_eq!(current.bytes(), 6 * MIB);
}

#[test]
fn owners_share_their_origin_budget_and_closing_refuses_new_reservations() {
    let ledger = VramLedger::new(8 * MIB);
    let tab1 = VramLedger::account(&ledger, OwnerId(1));
    let tab2 = VramLedger::account(&ledger, OwnerId(2));
    let a = tab1
        .reserve(GpuAlloc::buffer(BufferKind::Vertex, 5 * MIB))
        .unwrap();
    assert!(
        tab2.reserve(GpuAlloc::buffer(BufferKind::Vertex, 4 * MIB))
            .is_err()
    );
    let b = tab2
        .reserve(GpuAlloc::buffer(BufferKind::Index, 3 * MIB))
        .unwrap();
    assert_eq!(ledger.borrow().owner_bytes(OwnerId(1)), 5 * MIB);
    assert_eq!(ledger.borrow().owner_bytes(OwnerId(2)), 3 * MIB);
    assert_eq!(ledger.borrow().used(), 8 * MIB);
    tab1.close();
    assert_eq!(
        tab1.reserve(GpuAlloc::buffer(BufferKind::Uniform, 1))
            .unwrap_err(),
        QuotaError::Closed
    );
    drop(a);
    drop(b);
    assert_eq!(ledger.borrow().used(), 0);
    assert_eq!(ledger.borrow().reservations(), 0);
    assert!(tab2.would_fit(&GpuAlloc::buffer(BufferKind::Vertex, 8 * MIB)));
    assert!(!tab2.would_fit(&GpuAlloc::buffer(BufferKind::Vertex, 8 * MIB + 1)));
}

proptest::proptest! {
    /// Any sequence of reservations and drops keeps the ledger's count equal to what is alive
    /// and never over budget.
    #[test]
    fn the_count_is_what_is_alive(ops in proptest::collection::vec((0u64..(3 * MIB), proptest::bool::ANY), 0..64)) {
        let account = GpuAccount::standalone(8 * MIB);
        let mut alive = Vec::new();
        for (bytes, keep) in ops {
            if let Ok(r) = account.reserve(GpuAlloc::buffer(BufferKind::Storage, bytes)) {
                alive.push(r);
            }
            if !keep && !alive.is_empty() {
                alive.remove(0);
            }
            let sum: u64 = alive.iter().map(|r| r.bytes()).sum();
            proptest::prop_assert_eq!(account.bytes(), sum);
            proptest::prop_assert!(sum <= 8 * MIB);
        }
    }
}
