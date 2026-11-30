// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

#[cfg(feature = "page-about")]
pub mod about;
#[cfg(feature = "page-about")]
pub mod info;
#[cfg(feature = "pop-os")]
pub mod os_updates;
#[cfg(feature = "page-quick-share")]
pub mod quick_share;
#[cfg(feature = "page-remote-desktop")]
pub mod remote_desktop;
#[cfg(feature = "page-sign-in")]
pub mod sign_in;
#[cfg(feature = "page-users")]
pub mod users;

use cosmic_settings_page as page;

#[derive(Default)]
pub struct Page {
    entity: page::Entity,
}

impl page::Page<crate::pages::Message> for Page {
    fn set_id(&mut self, entity: page::Entity) {
        self.entity = entity;
    }

    fn info(&self) -> page::Info {
        page::Info::new("system", "system-users-symbolic").title(fl!("system"))
    }
}

impl page::AutoBind<crate::pages::Message> for Page {
    fn sub_pages(
        mut page: page::Insert<crate::pages::Message>,
    ) -> page::Insert<crate::pages::Message> {
        #[cfg(feature = "pop-os")]
        {
            page = page.sub_page::<os_updates::Page>();
        }

        #[cfg(feature = "page-users")]
        {
            page = page.sub_page::<users::Page>();
        }

        #[cfg(feature = "page-sign-in")]
        {
            page = page.sub_page::<sign_in::Page>();
        }

        #[cfg(feature = "page-remote-desktop")]
        {
            page = page.sub_page::<remote_desktop::Page>();
        }

        #[cfg(feature = "page-quick-share")]
        {
            page = page.sub_page::<quick_share::Page>();
        }

        #[cfg(feature = "page-about")]
        {
            page = page.sub_page::<about::Page>();
        }

        page
    }
}
