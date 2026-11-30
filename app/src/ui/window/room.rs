//! How the window shares its width between the mailboxes and the space on
//! screen (the mail's list and conversation, or the calendar).
//!
//! libadwaita's split views give each pane its own width and clip what
//! does not fit. [`arrange`] decides from the widths each part needs, in
//! pixels: the mailboxes fold away first to make room, and last, the
//! mail's list and conversation stack and show one at a time. [`Room`]
//! holds the window's panes and arranges them each time GTK hands it a
//! width.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use gtk::glib;
use gtk::subclass::prelude::*;

/// The narrowest width each part can take, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Needs {
    /// The mailboxes, or the calendar's own sidebar.
    pub mailboxes: i32,
    /// The mail's list beside its conversation, or the calendar,
    /// whichever is wider, without the window's buttons.
    pub space: i32,
    /// The mail's list beside its conversation alone. Below this and the
    /// window's buttons, the two stack and show one at a time.
    pub columns: i32,
    /// The window's own buttons (minimize, maximize, close), which sit
    /// at the end of the space's header unless the panel beside it takes
    /// them into its own.
    pub controls: i32,
}

/// What the window folds away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrangement {
    /// The mailboxes leave the side of the space and wait behind the
    /// list's sidebar button.
    pub mailboxes_fold: bool,
    /// The mail's list and conversation stack and show one at a time,
    /// with a back button, rather than sitting side by side.
    pub columns_fold: bool,
}

/// Arranges a window `width` pixels wide.
pub fn arrange(width: i32, needs: Needs) -> Arrangement {
    Arrangement {
        mailboxes_fold: width < needs.mailboxes + needs.space + needs.controls,
        columns_fold: width < needs.columns + needs.controls,
    }
}
type Decide = Box<dyn Fn(i32) -> Arrangement>;
type Apply = Box<dyn Fn(Arrangement)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Room {
        pub(super) child: RefCell<Option<gtk::Widget>>,
        pub(super) decide: RefCell<Option<Decide>>,
        pub(super) apply: RefCell<Option<Apply>>,
        /// The width GTK last handed over.
        pub(super) width: Cell<i32>,
        /// What the last decision was, applied or waiting to be.
        pub(super) arranged: Cell<Option<Arrangement>>,
        pub(super) queued: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Room {
        const NAME: &'static str = "MailrsWindowRoom";
        type Type = super::Room;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Room {
        fn constructed(&self) {
            self.parent_constructed();
            // A new arrangement lands on the next idle, so for one frame
            // the panes can be wider than the window.
            self.obj().set_overflow(gtk::Overflow::Hidden);
        }

        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Room {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.child.borrow().clone() else {
                return (0, 0, -1, -1);
            };
            let measured = child.measure(orientation, for_size);
            match orientation {
                // The width the panes ask for follows the arrangement,
                // which follows the width: asking for it would let the
                // window grow each time the panel widens. The room takes
                // any width and arranges the panes to fit.
                gtk::Orientation::Horizontal => (0, measured.1, -1, -1),
                _ => measured,
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let Some(child) = self.child.borrow().clone() else {
                return;
            };
            self.width.set(width);
            self.decide();
            let (min, _, _, _) = child.measure(gtk::Orientation::Horizontal, height);
            child.allocate(width.max(min), height, baseline, None);
        }
    }

    impl Room {
        /// Decides again for the last width, and applies the answer on
        /// the next idle when it differs from the last one. Changing a
        /// split view's state changes the sizes its panes ask for, which
        /// GTK does not take in the middle of handing out space.
        pub(super) fn decide(&self) {
            let width = self.width.get();
            if width <= 0 {
                return;
            }
            let Some(arranged) = self.decide.borrow().as_ref().map(|decide| decide(width)) else {
                return;
            };
            if self.arranged.replace(Some(arranged)) == Some(arranged) || self.queued.replace(true)
            {
                return;
            }
            let room = self.obj().downgrade();
            glib::idle_add_local_once(move || {
                let Some(room) = room.upgrade() else { return };
                let imp = room.imp();
                imp.queued.set(false);
                let Some(arranged) = imp.arranged.get() else {
                    return;
                };
                // Applying can close the panel, which asks for a decision
                // of its own; no borrow may be held across it.
                let apply = imp.apply.take();
                if let Some(apply) = &apply {
                    apply(arranged);
                }
                imp.apply.replace(apply);
            });
        }
    }
}

glib::wrapper! {
    /// Holds the window's panes and arranges them for the width it gets.
    pub struct Room(ObjectSubclass<imp::Room>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Room {
    /// Holds `child`. Each time the width or what the panes need changes,
    /// `decide` works out an arrangement for the width, and `apply` puts
    /// a new one on screen.
    pub fn new(
        child: &impl IsA<gtk::Widget>,
        decide: impl Fn(i32) -> Arrangement + 'static,
        apply: impl Fn(Arrangement) + 'static,
    ) -> Room {
        let room: Room = glib::Object::new();
        child.set_parent(&room);
        let imp = room.imp();
        imp.child.replace(Some(child.clone().upcast()));
        imp.decide.replace(Some(Box::new(decide)));
        imp.apply.replace(Some(Box::new(apply)));
        room
    }

    /// Decides again, for a change GTK does not hand a new width for,
    /// such as the panel opening or closing.
    pub fn rearrange(&self) {
        self.imp().decide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the demo's mail measures at the default text size, with a
    /// conversation open.
    const MAIL: Needs = Needs {
        mailboxes: 257,
        space: 767,
        columns: 767,
        controls: 108,
    };

    #[test]
    fn a_wide_window_keeps_everything_side_by_side() {
        assert_eq!(
            arrange(1600, MAIL),
            Arrangement {
                mailboxes_fold: false,
                columns_fold: false,
            }
        );
    }

    #[test]
    fn the_space_needs_room_for_the_window_buttons() {
        assert!(arrange(1100, MAIL).mailboxes_fold);
    }

    #[test]
    fn the_mailboxes_stay_while_everything_fits() {
        assert!(!arrange(1330, MAIL).mailboxes_fold);
    }

    #[test]
    fn the_mailboxes_fold_when_the_space_alone_does_not_fit_beside_them() {
        assert!(arrange(1000, MAIL).mailboxes_fold);
    }

    #[test]
    fn a_window_too_narrow_for_the_list_beside_the_conversation_stacks_them() {
        for width in [874, 800, 700, 620] {
            assert!(arrange(width, MAIL).columns_fold, "at {width}");
        }
    }

    #[test]
    fn the_list_stays_beside_the_conversation_while_both_fit() {
        for width in [875, 900, 1100, 1440] {
            assert!(!arrange(width, MAIL).columns_fold, "at {width}");
        }
    }

    #[test]
    fn the_calendar_does_not_stack_the_mail() {
        let wide_calendar = Needs {
            space: 1000,
            ..MAIL
        };
        assert!(!arrange(900, wide_calendar).columns_fold);
    }

    #[test]
    fn whatever_sits_side_by_side_fits_the_window() {
        // The list over the conversation, once they stack.
        const STACKED: i32 = 467;
        for width in (360..2400).step_by(7) {
            let arranged = arrange(width, MAIL);
            let mut used = if arranged.columns_fold {
                STACKED
            } else {
                MAIL.space
            };
            if !arranged.mailboxes_fold {
                used += MAIL.mailboxes;
            }
            used += MAIL.controls;
            // A space too wide for the window on its own has nothing
            // left to fold; every other arrangement fits.
            let least = STACKED + MAIL.controls;
            assert!(used <= width.max(least), "at {width}");
        }
    }
}
