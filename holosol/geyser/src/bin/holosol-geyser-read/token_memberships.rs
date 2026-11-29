//! Count the unfiltered token owner/mint index insertions supported by the frozen state.
use {
    holosol::site::Site,
    serde_json::{Value, json},
    spl_generic_token::{
        token::{self, GenericTokenAccount},
        token_2022,
    },
};

#[derive(Default)]
struct Program {
    owned: u64,
    owner: u64,
    mint: u64,
    both: u64,
}

impl Program {
    fn observe<G: GenericTokenAccount>(&mut self, data: &[u8]) {
        self.owned += 1;
        // Keep the same checked getters called by AccountsIndex::update_spl_token_secondary_indexes.
        let owner = G::unpack_account_owner(data).is_some();
        let mint = G::unpack_account_mint(data).is_some();
        self.owner += u64::from(owner);
        self.mint += u64::from(mint);
        self.both += u64::from(owner && mint);
    }

    fn report(&self) -> Value {
        json!({"program_owned":self.owned,"owner_memberships":self.owner,
               "mint_memberships":self.mint,"both":self.both})
    }
}

#[derive(Default)]
pub(super) struct Memberships {
    legacy: Program,
    extended: Program,
}

impl Memberships {
    pub(super) fn observe(&mut self, owner: Site, data: &[u8]) {
        if owner.0 == token::ID.to_bytes() {
            self.legacy.observe::<token::Account>(data);
        } else if owner.0 == token_2022::ID.to_bytes() {
            self.extended.observe::<token_2022::Account>(data);
        }
    }

    pub(super) fn report(&self) -> Value {
        json!({"legacy":self.legacy.report(),"token_2022":self.extended.report(),
               "parser":"spl-generic-token 2.0.1"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_native_size_initialization_and_extension_rules() {
        let mut state = Memberships::default();
        let legacy = Site(token::ID.to_bytes());
        let extended = Site(token_2022::ID.to_bytes());
        let mut data = vec![0u8; 165];
        state.observe(legacy, &data);
        data[108] = 1;
        state.observe(legacy, &data);
        state.observe(extended, &data);
        data.push(2);
        state.observe(legacy, &data);
        state.observe(extended, &data);
        data[165] = 1;
        state.observe(extended, &data);
        data.resize(355, 0);
        data[165] = 2;
        state.observe(extended, &data);
        state.observe(Site([0; 32]), &data);
        let r = state.report();
        assert_eq!(
            r["legacy"],
            json!({"program_owned":3,"owner_memberships":1,"mint_memberships":1,"both":1})
        );
        assert_eq!(
            r["token_2022"],
            json!({"program_owned":4,"owner_memberships":2,"mint_memberships":2,"both":2})
        );
    }
}
