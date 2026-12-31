//! Async resource and query state helper (`no_std + alloc`).
//!
//! Represents the lifecycle of a fetched value (`Idle`, `Loading`, `Ready`,
//! `Error`), including stale-while-revalidate support via [`Resource::reload`].

/// Lifecycle state of an asynchronous value or query.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Resource<T, E> {
    /// Request has not been started yet.
    #[default]
    Idle,
    /// Request is in flight, optionally preserving the last loaded value.
    Loading(Option<T>),
    /// Most recent request succeeded.
    Ready(T),
    /// Most recent request failed.
    Error(E),
}

impl<T, E> Resource<T, E> {
    /// Returns `true` while a request is in flight.
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading(_))
    }

    /// Returns `true` when fresh data is available.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    /// Returns `true` when the last request failed.
    pub fn is_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }

    /// Borrow the loaded value if available (including stale data while reloading).
    pub fn data(&self) -> Option<&T> {
        match self {
            Self::Ready(v) => Some(v),
            Self::Loading(Some(v)) => Some(v),
            _ => None,
        }
    }

    /// Borrow the error if the resource is in [`Self::Error`].
    pub fn error(&self) -> Option<&E> {
        match self {
            Self::Error(e) => Some(e),
            _ => None,
        }
    }

    /// Transition into [`Self::Loading`], keeping any previously loaded value
    /// for stale-while-revalidate UI.
    pub fn reload(self) -> Self {
        match self {
            Self::Ready(v) => Self::Loading(Some(v)),
            Self::Loading(prev) => Self::Loading(prev),
            Self::Idle | Self::Error(_) => Self::Loading(None),
        }
    }

    /// Transform the value inside [`Self::Ready`] or stale [`Self::Loading`].
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Resource<U, E> {
        match self {
            Self::Idle => Resource::Idle,
            Self::Loading(opt) => Resource::Loading(opt.map(f)),
            Self::Ready(v) => Resource::Ready(f(v)),
            Self::Error(e) => Resource::Error(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_transitions_and_stale_data() {
        let r: Resource<i32, &'static str> = Resource::default();
        assert_eq!(r, Resource::Idle);
        assert!(r.data().is_none());

        let loading = r.reload();
        assert!(loading.is_loading());
        assert!(loading.data().is_none());

        let ready: Resource<i32, &'static str> = Resource::Ready(42);
        assert!(ready.is_ready());
        assert_eq!(ready.data(), Some(&42));

        let reloading = ready.reload();
        assert!(reloading.is_loading());
        assert_eq!(reloading.data(), Some(&42));

        let mapped = reloading.map(|v| v * 2);
        assert_eq!(mapped.data(), Some(&84));

        let err: Resource<i32, &'static str> = Resource::Error("boom");
        assert!(err.is_error());
        assert_eq!(err.error(), Some(&"boom"));
    }
}
