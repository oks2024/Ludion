// The depth buffer's far end. "Order" grows with distance and is exact.
const DEPTH_FAR: f32 = 1.0;
const DEPTH_ORDER_FAR: f32 = 1.0;
fn depth_order(d: f32) -> f32 { return d; }
fn depth_order_inv(o: f32) -> f32 { return o; }
