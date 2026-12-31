pub mod adapter;

pub use adapter::{
    compute_file_sha256, DeliveryAdapter, DeliveryIntent, DeliveryObservation,
    FileAssetDeliveryAdapter, GitDeliveryAdapter,
};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
