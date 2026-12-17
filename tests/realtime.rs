use rptadv_audio_crosspoint::{Crosspoint, SignalState};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

struct MeasuredAllocator;

thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: MeasuredAllocator = MeasuredAllocator;

unsafe impl GlobalAlloc for MeasuredAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNT.try_with(|count| count.set(count.get().map(|value| value + 1)));
        // SAFETY: the standard allocator receives the original layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: pointer and layout are forwarded to the allocating allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[test]
fn all_three_by_three_routing_patterns_render_without_allocating() {
    let inputs = [[0.125, 0.25], [0.25, 0.5], [0.5, 1.0]];
    let sources = inputs.each_ref().map(|input| Some(input.as_slice()));
    for mask in 0u16..512 {
        let route = [0, 1, 2].map(|sink| {
            (0..3)
                .filter(|source| mask & (1 << (3 * sink + source)) != 0)
                .collect::<Vec<_>>()
        });
        let plan = Crosspoint::prepare(3, &route.each_ref().map(Vec::as_slice)).unwrap();
        let mut output = [[0.0; 2]; 3];
        COUNT.with(|count| count.set(Some(0)));
        let states = [0, 1, 2].map(|sink| plan.render(sink, &sources, &mut output[sink]));
        let signals = [0, 1, 2].map(|sink| {
            plan.signals(
                sink,
                &[
                    None,
                    Some(SignalState {
                        ptt_requested: true,
                        ..SignalState::default()
                    }),
                    None,
                ],
            )
        });
        let allocation_count = COUNT.with(|count| count.replace(None));
        assert_eq!(states, [Ok(()); 3]);
        assert_eq!(allocation_count, Some(0), "mask {mask:09b}");
        for (sink, selected) in route.iter().enumerate() {
            assert_eq!(
                signals[sink].as_ref().unwrap().ptt_requested,
                selected.contains(&1)
            );
            let expected: [f32; 2] = std::array::from_fn(|frame| {
                selected.iter().map(|&input| inputs[input][frame]).sum()
            });
            assert_eq!(output[sink], expected, "sink {sink}, mask {mask:09b}");
        }
    }
}
