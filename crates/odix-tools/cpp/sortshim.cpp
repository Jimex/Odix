// C entry points into the shared MDX sort module, for the converter's key
// order check. Mirrors the dispatch in native-lib-sort-key.cpp, without JNI.

#include "mdx_builder_sort.h"
#include "unicode_fold_sort.h"
#include "mdict_utils_sort.h"

#include <cstring>

extern "C" int odix_sort_key(const uint8_t* data, size_t len, int mode, int isUtf16,
                            int foldCase, int alphaAndDigitOnly, const char* encodingLower,
                            uint8_t* out, size_t cap, size_t* outLen)
{
    SortOptions o;
    o.mode = static_cast<SortMode>(mode);
    o.isUtf16 = isUtf16 != 0;
    o.foldCase = foldCase != 0;
    o.alphaAndDigitOnly = alphaAndDigitOnly != 0;
    o.encodingLabelLower = encodingLower ? encodingLower : "";
    SortKeyResult r;
    switch (o.mode) {
        case SortMode::MdxBuilder:      r = MdxBuilderMakeSortKey(data, len, o); break;
        case SortMode::UnicodeCaseFold: r = UnicodeFoldMakeSortKey(data, len, o); break;
        case SortMode::MdictUtils:      r = MdictUtilsMakeSortKey(data, len, o); break;
        default: return -1;
    }
    if (!r.ok) return -2;
    *outLen = r.key.size();
    if (r.key.size() > cap) return -3;
    if (!r.key.empty()) std::memcpy(out, r.key.data(), r.key.size());
    return 0;
}

extern "C" int odix_sort_compare(const uint8_t* a, size_t la, const uint8_t* b, size_t lb,
                                int mode, int isUtf16)
{
    switch (static_cast<SortMode>(mode)) {
        case SortMode::MdxBuilder:      return MdxBuilderCompareSortKey(a, la, b, lb, false, isUtf16 != 0);
        case SortMode::UnicodeCaseFold: return UnicodeFoldCompareSortKey(a, la, b, lb, false);
        case SortMode::MdictUtils:      return MdictUtilsCompareSortKey(a, la, b, lb, false);
    }
    return 0;
}
