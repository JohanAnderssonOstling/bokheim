use super::LibraryService;

impl LibraryService {
    pub(crate) fn request_remote_work(&self) {
        for library in self.open_handles() {
            library.request_remote_refresh();
        }
    }
}
