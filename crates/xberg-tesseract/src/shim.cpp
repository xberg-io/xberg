#include <tesseract/capi.h>

#ifndef XBERG_PATCHED_TESSERACT
namespace {
// An unpatched library can keep the pointer to a page result it has just deleted. Dropping the
// pointer before the cleanup leaks a result that was still live, but never frees one twice. ~keep
struct PageResultSlot : tesseract::TessBaseAPI {
    static void forget(tesseract::TessBaseAPI *api) {
        api->*(&PageResultSlot::page_res_) = nullptr;
    }
};
} // namespace
#endif

extern "C" {

int xberg_tess_clear(void *handle);

// A caught exception in recognition or layout analysis leaves the page results half built, and
// Tesseract's later reads dereference them. ~keep
static void discard_partial_results(void *handle) {
#ifndef XBERG_PATCHED_TESSERACT
    if (handle != nullptr) {
        PageResultSlot::forget(static_cast<TessBaseAPI *>(handle));
    }
#endif
    xberg_tess_clear(handle);
}

int xberg_tess_recognize(void *handle, void *monitor) {
    try {
        return TessBaseAPIRecognize(static_cast<TessBaseAPI *>(handle),
                                    static_cast<ETEXT_DESC *>(monitor));
    } catch (...) {
        discard_partial_results(handle);
        return -1;
    }
}

char *xberg_tess_get_hocr_text(void *handle, int page) {
    try {
        return TessBaseAPIGetHOCRText(static_cast<TessBaseAPI *>(handle), page);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

char *xberg_tess_get_utf8_text(void *handle) {
    try {
        return TessBaseAPIGetUTF8Text(static_cast<TessBaseAPI *>(handle));
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

int xberg_tess_is_valid_character(void *handle, const char *utf8_character) {
    if (handle == nullptr || utf8_character == nullptr) {
        return -1;
    }
    try {
        return static_cast<TessBaseAPI *>(handle)->IsValidCharacter(utf8_character) ? 1 : 0;
    } catch (...) {
        return -1;
    }
}

int xberg_tess_clear(void *handle) {
    if (handle == nullptr) {
        return -1;
    }
    try {
        TessBaseAPIClear(static_cast<TessBaseAPI *>(handle));
        return 0;
    } catch (...) {
        return -1;
    }
}

int xberg_tess_detect_orientation_script(void *handle, int *orient_deg, float *orient_conf,
                                         const char **script_name, float *script_conf) {
    try {
        return TessBaseAPIDetectOrientationScript(static_cast<TessBaseAPI *>(handle), orient_deg,
                                                  orient_conf, script_name, script_conf);
    } catch (...) {
        return 0;
    }
}

// Same signatures as the C entry points they wrap: `api.rs` and `page_iterator.rs` bind these with
// `#[link_name]`, so no C++ exception can unwind out of them into Rust. ~keep

int xberg_TessBaseAPIInit1(TessBaseAPI *handle, const char *datapath, const char *language,
                           TessOcrEngineMode oem, char **configs, int configs_size) {
    try {
        return TessBaseAPIInit1(handle, datapath, language, oem, configs, configs_size);
    } catch (...) {
        return -1;
    }
}

int xberg_TessBaseAPIInit2(TessBaseAPI *handle, const char *datapath, const char *language,
                           TessOcrEngineMode oem) {
    try {
        return TessBaseAPIInit2(handle, datapath, language, oem);
    } catch (...) {
        return -1;
    }
}

int xberg_TessBaseAPIInit3(TessBaseAPI *handle, const char *datapath, const char *language) {
    try {
        return TessBaseAPIInit3(handle, datapath, language);
    } catch (...) {
        return -1;
    }
}

int xberg_TessBaseAPIInit4(TessBaseAPI *handle, const char *datapath, const char *language,
                           TessOcrEngineMode mode, char **configs, int configs_size,
                           char **vars_vec, char **vars_values, size_t vars_vec_size,
                           BOOL set_only_non_debug_params) {
    try {
        return TessBaseAPIInit4(handle, datapath, language, mode, configs, configs_size, vars_vec,
                                vars_values, vars_vec_size, set_only_non_debug_params);
    } catch (...) {
        return -1;
    }
}

int xberg_TessBaseAPIInit5(TessBaseAPI *handle, const char *data, int data_size,
                           const char *language, TessOcrEngineMode mode, char **configs,
                           int configs_size, char **vars_vec, char **vars_values,
                           size_t vars_vec_size, BOOL set_only_non_debug_params) {
    try {
        return TessBaseAPIInit5(handle, data, data_size, language, mode, configs, configs_size,
                                vars_vec, vars_values, vars_vec_size, set_only_non_debug_params);
    } catch (...) {
        return -1;
    }
}

// The C entry points of the next three return nothing, so these report a caught exception as -1.
// ~keep

int xberg_tess_init_for_analyse_page(void *handle) {
    try {
        TessBaseAPIInitForAnalysePage(static_cast<TessBaseAPI *>(handle));
        return 0;
    } catch (...) {
        return -1;
    }
}

int xberg_tess_set_image(void *handle, const unsigned char *imagedata, int width, int height,
                         int bytes_per_pixel, int bytes_per_line) {
    try {
        TessBaseAPISetImage(static_cast<TessBaseAPI *>(handle), imagedata, width, height,
                            bytes_per_pixel, bytes_per_line);
        return 0;
    } catch (...) {
        // Drop the previous image so a later read cannot return its text. ~keep
        xberg_tess_clear(handle);
        return -1;
    }
}

int xberg_tess_set_image_2(void *handle, void *pix) {
    try {
        TessBaseAPISetImage2(static_cast<TessBaseAPI *>(handle), static_cast<struct Pix *>(pix));
        return 0;
    } catch (...) {
        // Drop the previous image so a later read cannot return its text. ~keep
        xberg_tess_clear(handle);
        return -1;
    }
}

int xberg_TessBaseAPIMeanTextConf(TessBaseAPI *handle) {
    try {
        return TessBaseAPIMeanTextConf(handle);
    } catch (...) {
        discard_partial_results(handle);
        return -1;
    }
}

int *xberg_TessBaseAPIAllWordConfidences(TessBaseAPI *handle) {
    try {
        return TessBaseAPIAllWordConfidences(handle);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

char *xberg_TessBaseAPIGetAltoText(TessBaseAPI *handle, int page) {
    try {
        return TessBaseAPIGetAltoText(handle, page);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

char *xberg_TessBaseAPIGetTsvText(TessBaseAPI *handle, int page) {
    try {
        return TessBaseAPIGetTsvText(handle, page);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

char *xberg_TessBaseAPIGetBoxText(TessBaseAPI *handle, int page) {
    try {
        return TessBaseAPIGetBoxText(handle, page);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

char *xberg_TessBaseAPIGetLSTMBoxText(TessBaseAPI *handle, int page) {
    try {
        return TessBaseAPIGetLSTMBoxText(handle, page);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

char *xberg_TessBaseAPIGetWordStrBoxText(TessBaseAPI *handle, int page) {
    try {
        return TessBaseAPIGetWordStrBoxText(handle, page);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

char *xberg_TessBaseAPIGetUNLVText(TessBaseAPI *handle) {
    try {
        return TessBaseAPIGetUNLVText(handle);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

TessPageIterator *xberg_TessBaseAPIAnalyseLayout(TessBaseAPI *handle) {
    try {
        return TessBaseAPIAnalyseLayout(handle);
    } catch (...) {
        discard_partial_results(handle);
        return nullptr;
    }
}

TessResultIterator *xberg_TessBaseAPIGetIterator(TessBaseAPI *handle) {
    try {
        return TessBaseAPIGetIterator(handle);
    } catch (...) {
        return nullptr;
    }
}

TessMutableIterator *xberg_TessBaseAPIGetMutableIterator(TessBaseAPI *handle) {
    try {
        return TessBaseAPIGetMutableIterator(handle);
    } catch (...) {
        return nullptr;
    }
}

struct Pix *xberg_TessBaseAPIGetThresholdedImage(TessBaseAPI *handle) {
    try {
        return TessBaseAPIGetThresholdedImage(handle);
    } catch (...) {
        return nullptr;
    }
}

// The four box readers return 0 with the boxes in `boxes` (null when the page has none) and -1 on
// failure, so that a failed read is not mistaken for a page without boxes. ~keep
int xberg_tess_get_words(void *handle, void **boxes) {
    if (handle == nullptr) {
        return -1;
    }
    try {
        *boxes = TessBaseAPIGetWords(static_cast<TessBaseAPI *>(handle), nullptr);
        return 0;
    } catch (...) {
        discard_partial_results(handle);
        return -1;
    }
}

int xberg_tess_get_regions(void *handle, void **boxes) {
    if (handle == nullptr) {
        return -1;
    }
    try {
        *boxes = TessBaseAPIGetRegions(static_cast<TessBaseAPI *>(handle), nullptr);
        return 0;
    } catch (...) {
        discard_partial_results(handle);
        return -1;
    }
}

int xberg_tess_get_textlines(void *handle, void **boxes, int **blockids, int **paraids) {
    if (handle == nullptr) {
        return -1;
    }
    try {
        *boxes = TessBaseAPIGetTextlines1(static_cast<TessBaseAPI *>(handle), 0, 0, nullptr, blockids,
                                          paraids);
        return 0;
    } catch (...) {
        discard_partial_results(handle);
        return -1;
    }
}

int xberg_tess_get_component_images(void *handle, int level, int text_only, void **boxes,
                                    int **blockids) {
    if (handle == nullptr) {
        return -1;
    }
    try {
        *boxes = TessBaseAPIGetComponentImages(static_cast<TessBaseAPI *>(handle),
                                               static_cast<TessPageIteratorLevel>(level), text_only,
                                               nullptr, blockids);
        return 0;
    } catch (...) {
        discard_partial_results(handle);
        return -1;
    }
}

int xberg_TessBaseAPIAdaptToWordStr(TessBaseAPI *handle, TessPageSegMode mode,
                                    const char *wordstr) {
    try {
        return TessBaseAPIAdaptToWordStr(handle, mode, wordstr);
    } catch (...) {
        discard_partial_results(handle);
        return 0;
    }
}

int xberg_TessBaseAPIIsValidWord(TessBaseAPI *handle, const char *word) {
    try {
        return TessBaseAPIIsValidWord(handle, word);
    } catch (...) {
        return 0;
    }
}

int xberg_TessBaseAPIProcessPages(TessBaseAPI *handle, const char *filename,
                                  const char *retry_config, int timeout_millisec,
                                  TessResultRenderer *renderer) {
    try {
        return TessBaseAPIProcessPages(handle, filename, retry_config, timeout_millisec, renderer);
    } catch (...) {
        discard_partial_results(handle);
        return 0;
    }
}

int xberg_TessBaseAPIGetTextDirection(TessBaseAPI *handle, int *out_offset, float *out_slope) {
    try {
        return TessBaseAPIGetTextDirection(handle, out_offset, out_slope);
    } catch (...) {
        discard_partial_results(handle);
        return 0;
    }
}

int xberg_TessResultRendererAddImage(TessResultRenderer *renderer, TessBaseAPI *api) {
    try {
        return TessResultRendererAddImage(renderer, api);
    } catch (...) {
        discard_partial_results(api);
        return 0;
    }
}
}
