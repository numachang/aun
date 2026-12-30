//! WindowsのTSF（Text Services Framework）から使う、aunのDLL。
//!
//! # `unsafe`の前提
//!
//! TSFのオブジェクトは、作ったスレッド（STA）で、参照を持っている間だけ呼ぶ。これを
//! [`guard::Bound`]と`windows`クレートの参照カウントが守る。この前提だけで足りる`unsafe`には、
//! 理由を書かない。ほかの前提が要るところには、`SAFETY`を書く。

pub mod guard;
