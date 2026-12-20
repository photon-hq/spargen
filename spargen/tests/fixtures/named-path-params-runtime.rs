
#[cfg(test)]
mod named_path_params_tests {
    use super::{
        types, Client, DeleteNotePath, ExecuteFuture, GetCopiedItemPath, GetItemParams, GetItemPath,
        GetPairPath, HttpBackend, ListItemLinksPath, ReplaceItemPath,
    };
    use std::future::Future;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Waker};

    #[derive(Debug, Default)]
    struct CaptureUrl(Mutex<Option<String>>);

    impl HttpBackend for CaptureUrl {
        fn execute(&self, request: reqwest::Request) -> ExecuteFuture<'_> {
            *self.0.lock().unwrap() = Some(request.url().to_string());
            // Stop at the transport boundary: no socket, service or asynchronous runtime needed.
            Box::pin(std::future::pending())
        }
    }

    fn sent<F: Future>(backend: &CaptureUrl, future: F) -> String {
        let mut future = std::pin::pin!(future);
        assert!(future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
        backend.0.lock().unwrap().take().expect("a request was sent")
    }

    #[test]
    fn each_path_value_lands_in_its_own_segment() {
        let backend = Arc::new(CaptureUrl::default());
        let client = Client::with_backend(backend.clone(), "https://example.test").unwrap();
        let path = GetItemPath {
            item_id: "item-1".to_owned(),
            org_id: "org-1".to_owned(),
        };
        assert_eq!(
            sent(&backend, client.get_item(path, Some(GetItemParams::default().verbose(true)))),
            "https://example.test/orgs/org-1/items/item-1?verbose=true"
        );
        let body = types::Item { name: "n".to_owned() };
        let path = ReplaceItemPath {
            org_id: "org-2".to_owned(),
            item_id: "item-2".to_owned(),
        };
        assert_eq!(
            sent(&backend, client.replace_item(path, 7, None, &body)),
            "https://example.test/orgs/org-2/items/item-2?revision=7"
        );
        let path = DeleteNotePath {
            org_id: "o".to_owned(),
            item_id: "i".to_owned(),
            r#type: "t".to_owned(),
            path: "p".to_owned(),
        };
        assert_eq!(
            sent(&backend, client.delete_note(path, None)),
            "https://example.test/orgs/o/items/i/notes/t/p"
        );
        let path = GetCopiedItemPath {
            org_id: "o".to_owned(),
            item_id: "i".to_owned(),
        };
        assert_eq!(
            sent(&backend, client.get_copied_item(path, None)),
            "https://example.test/orgs/o/copies/o/items/i"
        );
        // The path's itemId never stands in for the required query argument of the same name.
        let path = ListItemLinksPath {
            org_id: "o".to_owned(),
            item_id: "path-item".to_owned(),
        };
        assert_eq!(
            sent(&backend, client.list_item_links(path, "query-item".to_owned(), None)),
            "https://example.test/orgs/o/items/path-item/links?itemId=query-item"
        );
        // Two path parameters of one Rust spelling are two fields, the second disambiguated.
        let path = GetPairPath {
            org_id: "o".to_owned(),
            pair_id: "camel".to_owned(),
            pair_id_fc5f0205: "snake".to_owned(),
        };
        assert_eq!(
            sent(&backend, client.get_pair(path, None)),
            "https://example.test/orgs/o/pairs/camel/snake"
        );
    }

    #[test]
    fn a_single_path_parameter_stays_positional() {
        let backend = Arc::new(CaptureUrl::default());
        let client = Client::with_backend(backend.clone(), "https://example.test").unwrap();
        assert_eq!(
            sent(&backend, client.get_org("org-3".to_owned(), None)),
            "https://example.test/orgs/org-3"
        );
    }
}
