/* The sizes and a few offsets of sigil's structs as its own header lays them out, for the bindings'
 * tests to hold `ffi.rs` to — see build.rs. */
#include <stddef.h>
#include <sigil.h>

/* sigil's sync calls refuse a struct of any version but the one they were built with, so a release
 * that moves on stops the build here rather than every sync at run time. */
#if SIGIL_SYNC_REQUEST_V5 != 5 || SIGIL_SYNC_RESULT_V4 != 4
#error "sigil's sync structs are of another version than src/sigil/ffi.rs lays out"
#endif

size_t deckhand_sigil_sizeof_result(void) { return sizeof(sigil_result); }
size_t deckhand_sigil_sizeof_support(void) { return sizeof(sigil_support); }
size_t deckhand_sigil_sizeof_options(void) { return sizeof(sigil_options); }
size_t deckhand_sigil_sizeof_save_member(void) { return sizeof(sigil_save_member); }
size_t deckhand_sigil_sizeof_save_request(void) { return sizeof(sigil_save_request); }
size_t deckhand_sigil_sizeof_save_unit(void) { return sizeof(sigil_save_unit); }
size_t deckhand_sigil_sizeof_layout_info(void) { return sizeof(sigil_layout_info); }
size_t deckhand_sigil_sizeof_sync_request(void) { return sizeof(sigil_sync_request); }
size_t deckhand_sigil_sizeof_sync_result(void) { return sizeof(sigil_sync_result); }
size_t deckhand_sigil_sizeof_card_entry(void) { return sizeof(sigil_card_entry); }
size_t deckhand_sigil_sizeof_card_listing(void) { return sizeof(sigil_card_listing); }
size_t deckhand_sigil_sizeof_sync_companion(void) { return sizeof(sigil_sync_companion); }
size_t deckhand_sigil_sizeof_sync_other_id(void) { return sizeof(sigil_sync_other_id); }
size_t deckhand_sigil_offsetof_sync_result_problem(void) { return offsetof(sigil_sync_result, problem); }
size_t deckhand_sigil_offsetof_sync_result_other_id_count(void) { return offsetof(sigil_sync_result, other_id_count); }
size_t deckhand_sigil_offsetof_sync_request_remove(void) { return offsetof(sigil_sync_request, remove); }
size_t deckhand_sigil_offsetof_sync_request_make_dir(void) { return offsetof(sigil_sync_request, make_dir); }
size_t deckhand_sigil_offsetof_save_request_n64_goodname(void) { return offsetof(sigil_save_request, n64_goodname); }
size_t deckhand_sigil_offsetof_save_unit_alternate_count(void) { return offsetof(sigil_save_unit, alternate_count); }
size_t deckhand_sigil_offsetof_result_n64_md5_n64(void) { return offsetof(sigil_result, n64_md5_n64); }
