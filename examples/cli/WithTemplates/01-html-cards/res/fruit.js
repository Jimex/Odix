// Readers dispatch odix:entries once the entries are on the page, in both display models.
document.addEventListener("odix:entries", function (e) {
  e.detail.ids.forEach(function (id) {
    var card = document.querySelector('[data-entry="' + id + '"]');
    if (card) card.classList.add("shown");
  });
});
